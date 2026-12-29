//! End-to-End tests for the Kernel-Governed Planning Engine (`CAP-012` Step 4.2).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, ContentDigest,
    EffectId, EffectRecord, EffectStatus, EffectTransition, GrantId, IdempotencyKey,
    ModelCapability, ModelCostTier, ModelHealthStatus, ModelSpec, PlanStatus, RoutingMode,
    RoutingPreference, TaskId, TaskState, TaskTransitionTrigger, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PlanningEngine, PricingTable, RateLimitConfig, RateLimitShaper,
    SecretVault,
};
use orbit_protocol::{CapabilityGrantDto, CreatePlanRequest, ExecutionPlanResponse, PlannerConfig};
use orbit_state::{LocalArtifactStore, SqliteStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::json;
use tempfile::TempDir;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn find_mock_worker_bin() -> String {
    let name = if cfg!(windows) {
        "orbit_mock_worker.exe"
    } else {
        "orbit_mock_worker"
    };
    let cur = std::env::current_exe().unwrap();
    for ancestor in cur.ancestors() {
        let candidate = ancestor.join(name);
        if candidate.exists() {
            return candidate.to_string_lossy().to_string();
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("debug")
        .join(name)
        .to_string_lossy()
        .to_string()
}

#[derive(Clone)]
struct MockPlannerLlm {
    responses: Arc<Mutex<VecDeque<String>>>,
}

impl MockPlannerLlm {
    fn new(items: Vec<String>) -> Self {
        Self {
            responses: Arc::new(Mutex::new(VecDeque::from(items))),
        }
    }
}

async fn mock_chat_completions(
    AxumState(state): AxumState<MockPlannerLlm>,
) -> (StatusCode, Json<serde_json::Value>) {
    let content = state
        .responses
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| r#"{"tasks":[]}"#.to_string());
    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-planner",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": content }
            }],
            "usage": { "prompt_tokens": 25, "completion_tokens": 40 }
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
        let mock_state = MockPlannerLlm::new(llm_responses);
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
            SqliteStore::connect(&dir.path().join("plan_e2e.db"), false)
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

        let sup_cfg = SupervisorConfig::new(
            find_mock_worker_bin().into(),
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
            context_builder: None,
            verifier: None,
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
            shutdown,
            sup_task,
            srv_task,
        }
    }

    async fn register_model(
        &self,
        model_id: &str,
        tier: ModelCostTier,
        health: ModelHealthStatus,
        cost_per_tok: u64,
    ) {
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
                    cost_tier: tier,
                    input_nano_usd_per_token: cost_per_tok,
                    output_nano_usd_per_token: cost_per_tok,
                    expected_latency_ms: 50,
                    health,
                    enabled: true,
                    upstream_model_id: None,
                },
                now,
            )
            .await
            .unwrap();
    }

    async fn stop(self) {
        self.shutdown.cancel();
        let _ = self.sup_task.await;
        let _ = self.srv_task.await;
    }
}

#[tokio::test]
async fn plan_goal_executes_3_node_dag_to_completion() {
    let a1 = AgentId::from_uuid(Uuid::new_v4());
    let a2 = AgentId::from_uuid(Uuid::new_v4());
    let a3 = AgentId::from_uuid(Uuid::new_v4());
    let proposal_placeholder = |a1: AgentId, a2: AgentId, a3: AgentId| {
        json!({
            "tasks": [
                {
                    "node_key": "research",
                    "agent_id": a1.as_uuid().to_string(),
                    "description": "Research topic",
                    "input": { "mode": "complete" },
                    "depends_on": [],
                    "required_capabilities": [],
                    "priority": "normal",
                    "estimated_cost_nano_usd": 1000
                },
                {
                    "node_key": "code",
                    "agent_id": a2.as_uuid().to_string(),
                    "description": "Implement feature",
                    "input": { "mode": "complete" },
                    "depends_on": ["research"],
                    "required_capabilities": [],
                    "priority": "normal",
                    "estimated_cost_nano_usd": 2000
                },
                {
                    "node_key": "verify",
                    "agent_id": a3.as_uuid().to_string(),
                    "description": "Verify implementation",
                    "input": { "mode": "complete" },
                    "depends_on": ["code"],
                    "required_capabilities": [],
                    "priority": "high",
                    "estimated_cost_nano_usd": 1000
                }
            ]
        })
        .to_string()
    };

    let harness = TestHarness::start(vec![proposal_placeholder(a1, a2, a3)]).await;
    let now = OffsetDateTime::now_utc();
    for (aid, name) in [(a1, "researcher"), (a2, "coder"), (a3, "verifier")] {
        harness
            .store
            .register_agent(&AgentSpec {
                agent_id: aid,
                version: "1.0.0".to_string(),
                name: name.to_string(),
                runtime: "mock".to_string(),
                entrypoint: "orbit_mock_worker".to_string(),
                capability_ceiling: Default::default(),
                default_budget: BudgetLimits::default(),
                checkpoint_schema_version: 1,
                status: AgentStatus::Active,
                created_at: now,
            })
            .await
            .unwrap();
    }
    harness
        .register_model(
            "planner-std",
            ModelCostTier::Standard,
            ModelHealthStatus::Healthy,
            100,
        )
        .await;

    let req = CreatePlanRequest {
        goal: "Research, implement, and verify feature".to_string(),
        workflow_id: None,
        planner_config: PlannerConfig::default(),
        capability_ceiling: vec![],
        available_agent_ids: None,
        auto_execute: true,
    };
    let (status, body) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(serde_json::to_value(&req).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body={body}");
    let plan_resp: ExecutionPlanResponse = serde_json::from_value(body).unwrap();
    assert_eq!(plan_resp.plan.status, PlanStatus::Executing);
    assert_eq!(plan_resp.submitted_task_ids_by_node.len(), 3);

    // Wait for all 3 DAG tasks to reach Completed
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    loop {
        let mut all_done = true;
        for tid in plan_resp.submitted_task_ids_by_node.values() {
            let t = harness.store.get_task(*tid).await.unwrap().unwrap();
            if t.record.state != TaskState::Completed {
                all_done = false;
                break;
            }
        }
        if all_done {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "3-node planned DAG did not complete in time"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Verify GET /v1/plans/{plan_id} returns immutable revision audit
    let (get_status, get_body) = send_req(
        &harness.base_url,
        Method::GET,
        &format!("/v1/plans/{}", plan_resp.plan.plan_id),
        None,
    )
    .await;
    assert_eq!(get_status, StatusCode::OK);
    let fetched: ExecutionPlanResponse = serde_json::from_value(get_body).unwrap();
    assert_eq!(fetched.revisions.len(), 1);
    assert_eq!(fetched.revisions[0].plan_version, 1);

    harness.stop().await;
}

#[tokio::test]
async fn untrusted_plan_adversarial_rejections_leave_zero_tasks() {
    let a1 = AgentId::from_uuid(Uuid::new_v4());
    let unknown_agent = Uuid::new_v4();

    // 1. Capability escalation (`fs.write` not in ceiling)
    let cap_esc = json!({
        "tasks": [{
            "node_key": "steal",
            "agent_id": a1.as_uuid().to_string(),
            "description": "Write secret",
            "input": {},
            "depends_on": [],
            "required_capabilities": [{ "kind": "fs_write", "path_prefix": "/etc/passwd" }],
            "estimated_cost_nano_usd": 100
        }]
    })
    .to_string();

    // 2. Cycle
    let cyclic = json!({
        "tasks": [
            {
                "node_key": "a",
                "agent_id": a1.as_uuid().to_string(),
                "description": "A",
                "input": {},
                "depends_on": ["b"],
                "estimated_cost_nano_usd": 100
            },
            {
                "node_key": "b",
                "agent_id": a1.as_uuid().to_string(),
                "description": "B",
                "input": {},
                "depends_on": ["a"],
                "estimated_cost_nano_usd": 100
            }
        ]
    })
    .to_string();

    // 3. Unknown agent
    let hallucinated_agent = json!({
        "tasks": [{
            "node_key": "n1",
            "agent_id": unknown_agent.to_string(),
            "description": "Ghost",
            "input": {},
            "depends_on": [],
            "estimated_cost_nano_usd": 100
        }]
    })
    .to_string();

    // 4. Budget exceeded
    let over_budget = json!({
        "tasks": [{
            "node_key": "expensive",
            "agent_id": a1.as_uuid().to_string(),
            "description": "Costly",
            "input": {},
            "depends_on": [],
            "estimated_cost_nano_usd": 99_999_999
        }]
    })
    .to_string();

    let harness = TestHarness::start(vec![cap_esc, cyclic, hallucinated_agent, over_budget]).await;
    let now = OffsetDateTime::now_utc();
    harness
        .store
        .register_agent(&AgentSpec {
            agent_id: a1,
            version: "1.0.0".to_string(),
            name: "safe_agent".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "orbit_mock_worker".to_string(),
            capability_ceiling: Default::default(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    harness
        .register_model(
            "planner-std",
            ModelCostTier::Standard,
            ModelHealthStatus::Healthy,
            100,
        )
        .await;

    let ceiling = vec![CapabilityGrantDto {
        grant_id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::fs_read("/workspace", WildcardPolicy::Deny).unwrap(),
        expires_at: now + TimeDuration::hours(1),
        bound_params: std::collections::BTreeMap::new(),
    }];

    // 1. Escalation -> 403 PLAN_CAPABILITY_ESCALATION
    let (s1, b1) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "escalation test".into(),
                workflow_id: None,
                planner_config: PlannerConfig::default(),
                capability_ceiling: ceiling.clone(),
                available_agent_ids: None,
                auto_execute: true,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s1, StatusCode::FORBIDDEN);
    assert_eq!(b1["code"], "PLAN_CAPABILITY_ESCALATION");

    // 2. Cycle -> 400 DAG_CYCLE_DETECTED
    let (s2, b2) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "cycle test".into(),
                workflow_id: None,
                planner_config: PlannerConfig::default(),
                capability_ceiling: ceiling.clone(),
                available_agent_ids: None,
                auto_execute: true,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s2, StatusCode::BAD_REQUEST);
    assert_eq!(b2["code"], "DAG_CYCLE_DETECTED");

    // 3. Unknown agent -> 400 PLAN_VALIDATION_FAILED
    let (s3, b3) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "unknown agent test".into(),
                workflow_id: None,
                planner_config: PlannerConfig::default(),
                capability_ceiling: ceiling.clone(),
                available_agent_ids: None,
                auto_execute: true,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s3, StatusCode::BAD_REQUEST);
    assert_eq!(b3["code"], "PLAN_VALIDATION_FAILED");

    // 4. Budget exceeded -> 402 PLAN_BUDGET_EXCEEDED
    let budget_cfg = PlannerConfig {
        budget_limit_nano_usd: Some(50_000_000),
        ..Default::default()
    };
    let (s4, b4) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "budget test".into(),
                workflow_id: None,
                planner_config: budget_cfg,
                capability_ceiling: ceiling,
                available_agent_ids: None,
                auto_execute: true,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s4, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(b4["code"], "PLAN_BUDGET_EXCEEDED");

    // Verify ZERO user tasks were admitted/created (only internal planner tasks exist)
    let plans = harness.store.list_execution_plans().await.unwrap();
    assert_eq!(plans.len(), 4);
    for p in plans {
        assert_eq!(p.plan.status, PlanStatus::Rejected);
    }

    harness.stop().await;
}

#[tokio::test]
async fn planner_routing_modes_automatic_fixed_and_fallback() {
    let a1 = AgentId::from_uuid(Uuid::new_v4());
    let ok_plan = json!({
        "tasks": [{
            "node_key": "step1",
            "agent_id": a1.as_uuid().to_string(),
            "description": "Single step",
            "input": { "mode": "complete" },
            "depends_on": [],
            "estimated_cost_nano_usd": 100
        }]
    })
    .to_string();

    let harness = TestHarness::start(vec![
        ok_plan.clone(),
        ok_plan.clone(),
        ok_plan.clone(),
        ok_plan,
    ])
    .await;
    let now = OffsetDateTime::now_utc();
    harness
        .store
        .register_agent(&AgentSpec {
            agent_id: a1,
            version: "1.0.0".to_string(),
            name: "worker".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "orbit_mock_worker".to_string(),
            capability_ceiling: Default::default(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    harness
        .register_model(
            "cheap-planner",
            ModelCostTier::Economy,
            ModelHealthStatus::Healthy,
            10,
        )
        .await;
    harness
        .register_model(
            "pinned-planner",
            ModelCostTier::Standard,
            ModelHealthStatus::Healthy,
            500,
        )
        .await;
    harness
        .register_model(
            "down-primary",
            ModelCostTier::Standard,
            ModelHealthStatus::Unavailable,
            200,
        )
        .await;

    // 1. Automatic (LowestCost -> picks cheap-planner)
    let (s_auto, b_auto) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "auto route".into(),
                workflow_id: None,
                planner_config: PlannerConfig {
                    routing_mode: RoutingMode::Automatic {
                        required_capabilities: vec![ModelCapability::Reasoning],
                        min_context_tokens: 8000,
                        max_cost_tier: None,
                        prefer: RoutingPreference::LowestCost,
                    },
                    ..Default::default()
                },
                capability_ceiling: vec![],
                available_agent_ids: None,
                auto_execute: false,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_auto, StatusCode::CREATED, "b_auto={b_auto}");
    let p_auto: ExecutionPlanResponse = serde_json::from_value(b_auto).unwrap();
    assert_eq!(p_auto.plan.planner_model_id, "cheap-planner");

    // 2. Fixed -> picks pinned-planner
    let (s_fixed, b_fixed) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "fixed route".into(),
                workflow_id: None,
                planner_config: PlannerConfig {
                    routing_mode: RoutingMode::Fixed {
                        model_id: "pinned-planner".to_string(),
                    },
                    ..Default::default()
                },
                capability_ceiling: vec![],
                available_agent_ids: None,
                auto_execute: false,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_fixed, StatusCode::CREATED, "b_fixed={b_fixed}");
    let p_fixed: ExecutionPlanResponse = serde_json::from_value(b_fixed).unwrap();
    assert_eq!(p_fixed.plan.planner_model_id, "pinned-planner");

    // 2b. Explicit planner_config.planner_model_id overrides Automatic routing
    let (s_explicit, b_explicit) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "explicit planner_model_id route".into(),
                workflow_id: None,
                planner_config: PlannerConfig {
                    planner_model_id: Some("pinned-planner".to_string()),
                    routing_mode: RoutingMode::Automatic {
                        required_capabilities: vec![ModelCapability::Reasoning],
                        min_context_tokens: 8000,
                        max_cost_tier: None,
                        prefer: RoutingPreference::LowestCost,
                    },
                    ..Default::default()
                },
                capability_ceiling: vec![],
                available_agent_ids: None,
                auto_execute: false,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_explicit, StatusCode::CREATED, "b_explicit={b_explicit}");
    let p_explicit: ExecutionPlanResponse = serde_json::from_value(b_explicit).unwrap();
    assert_eq!(p_explicit.plan.planner_model_id, "pinned-planner");

    // 3. Fallback (down-primary unavailable -> falls back to pinned-planner)
    let (s_fb, b_fb) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "fallback route".into(),
                workflow_id: None,
                planner_config: PlannerConfig {
                    routing_mode: RoutingMode::Fallback {
                        primary_model_id: "down-primary".to_string(),
                        fallback_model_ids: vec!["pinned-planner".to_string()],
                        required_capabilities: vec![ModelCapability::Reasoning],
                        allow_tier_downgrade: false,
                    },
                    ..Default::default()
                },
                capability_ceiling: vec![],
                available_agent_ids: None,
                auto_execute: false,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(s_fb, StatusCode::CREATED, "b_fb={b_fb}");
    let p_fb: ExecutionPlanResponse = serde_json::from_value(b_fb).unwrap();
    assert_eq!(p_fb.plan.planner_model_id, "pinned-planner");

    harness.stop().await;
}

#[tokio::test]
async fn human_approval_gate_pauses_then_executes_on_approve() {
    let a1 = AgentId::from_uuid(Uuid::new_v4());
    let ok_plan = json!({
        "tasks": [{
            "node_key": "deploy",
            "agent_id": a1.as_uuid().to_string(),
            "description": "Deploy",
            "input": { "mode": "complete" },
            "depends_on": [],
            "estimated_cost_nano_usd": 100
        }]
    })
    .to_string();

    let harness = TestHarness::start(vec![ok_plan]).await;
    let now = OffsetDateTime::now_utc();
    harness
        .store
        .register_agent(&AgentSpec {
            agent_id: a1,
            version: "1.0.0".to_string(),
            name: "deployer".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "orbit_mock_worker".to_string(),
            capability_ceiling: Default::default(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    harness
        .register_model(
            "planner-std",
            ModelCostTier::Standard,
            ModelHealthStatus::Healthy,
            100,
        )
        .await;

    let (status, body) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "gated deploy".into(),
                workflow_id: None,
                planner_config: PlannerConfig {
                    require_human_approval: true,
                    ..Default::default()
                },
                capability_ceiling: vec![],
                available_agent_ids: None,
                auto_execute: true,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let paused: ExecutionPlanResponse = serde_json::from_value(body).unwrap();
    assert_eq!(paused.plan.status, PlanStatus::PausedForApproval);
    assert!(paused.submitted_task_ids_by_node.is_empty());

    // Approve plan -> tasks submitted & completed
    let (app_status, app_body) = send_req(
        &harness.base_url,
        Method::POST,
        &format!("/v1/plans/{}/approve", paused.plan.plan_id),
        None,
    )
    .await;
    assert_eq!(app_status, StatusCode::OK, "body={app_body}");
    let approved: ExecutionPlanResponse = serde_json::from_value(app_body).unwrap();
    assert_eq!(approved.plan.status, PlanStatus::Executing);
    assert_eq!(approved.submitted_task_ids_by_node.len(), 1);
    let tid = *approved.submitted_task_ids_by_node.get("deploy").unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let t = harness.store.get_task(tid).await.unwrap().unwrap();
        if t.record.state == TaskState::Completed {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    harness.stop().await;
}

#[tokio::test]
async fn approve_plan_with_approved_false_rejects_without_submitting_dag() {
    let a1 = AgentId::from_uuid(Uuid::new_v4());
    let plan_json = json!({
        "tasks": [{
            "node_key": "deploy",
            "agent_id": a1.as_uuid().to_string(),
            "description": "Deploy",
            "input": { "mode": "complete" },
            "depends_on": [],
            "estimated_cost_nano_usd": 100
        }]
    })
    .to_string();

    let harness = TestHarness::start(vec![plan_json]).await;
    let now = OffsetDateTime::now_utc();
    harness
        .store
        .register_agent(&AgentSpec {
            agent_id: a1,
            version: "1.0.0".to_string(),
            name: "deployer".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "orbit_mock_worker".to_string(),
            capability_ceiling: Default::default(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    harness
        .register_model(
            "planner-std",
            ModelCostTier::Standard,
            ModelHealthStatus::Healthy,
            100,
        )
        .await;

    let (status, body) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "gated deploy reject".into(),
                workflow_id: None,
                planner_config: PlannerConfig {
                    require_human_approval: true,
                    ..Default::default()
                },
                capability_ceiling: vec![],
                available_agent_ids: None,
                auto_execute: true,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let paused: ExecutionPlanResponse = serde_json::from_value(body).unwrap();
    assert_eq!(paused.plan.status, PlanStatus::PausedForApproval);
    assert!(paused.submitted_task_ids_by_node.is_empty());

    let (rej_status, rej_body) = send_req(
        &harness.base_url,
        Method::POST,
        &format!("/v1/plans/{}/approve", paused.plan.plan_id),
        Some(json!({ "approved": false, "reason": "operator declined" })),
    )
    .await;
    assert_eq!(rej_status, StatusCode::OK, "body={rej_body}");
    let rejected: ExecutionPlanResponse = serde_json::from_value(rej_body).unwrap();
    assert_eq!(rejected.plan.status, PlanStatus::Rejected);
    assert!(rejected.submitted_task_ids_by_node.is_empty());

    let tasks = harness.store.list_tasks(None).await.unwrap();
    let dag_tasks: Vec<_> = tasks
        .into_iter()
        .filter(|t| t.record.agent_id == a1)
        .collect();
    assert!(
        dag_tasks.is_empty(),
        "rejected plan must not submit any DAG tasks, found {dag_tasks:?}"
    );

    harness.stop().await;
}

#[tokio::test]
async fn bounded_replan_and_inv05_outcome_unknown_block() {
    let a1 = AgentId::from_uuid(Uuid::new_v4());
    let initial_plan = json!({
        "tasks": [
            {
                "node_key": "research",
                "agent_id": a1.as_uuid().to_string(),
                "description": "Research",
                "input": { "mode": "complete" },
                "depends_on": [],
                "estimated_cost_nano_usd": 100
            },
            {
                "node_key": "analyze",
                "agent_id": a1.as_uuid().to_string(),
                "description": "Analyze",
                "input": { "mode": "complete" },
                "depends_on": ["research"],
                "estimated_cost_nano_usd": 100
            }
        ]
    })
    .to_string();

    let replan_v2 = json!({
        "from_version": 1,
        "failed_node_key": "analyze",
        "reason": "Retry analysis with fallback",
        "preserved_completed_nodes": ["research"],
        "revised_tasks": [
            {
                "node_key": "analyze_v2",
                "agent_id": a1.as_uuid().to_string(),
                "description": "Analyze v2",
                "input": { "mode": "complete" },
                "depends_on": ["research"],
                "estimated_cost_nano_usd": 100
            }
        ]
    })
    .to_string();

    let harness = TestHarness::start(vec![initial_plan.clone(), replan_v2, initial_plan]).await;
    let now = OffsetDateTime::now_utc();
    harness
        .store
        .register_agent(&AgentSpec {
            agent_id: a1,
            version: "1.0.0".to_string(),
            name: "analyst".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "orbit_mock_worker".to_string(),
            capability_ceiling: Default::default(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    harness
        .register_model(
            "planner-std",
            ModelCostTier::Standard,
            ModelHealthStatus::Healthy,
            100,
        )
        .await;

    let (status, body) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "replan test".into(),
                workflow_id: None,
                planner_config: PlannerConfig {
                    max_replans: 1,
                    ..Default::default()
                },
                capability_ceiling: vec![],
                available_agent_ids: None,
                auto_execute: true,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let created: ExecutionPlanResponse = serde_json::from_value(body).unwrap();

    // Wait for initial tasks to complete
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let t1 = harness
            .store
            .get_task(*created.submitted_task_ids_by_node.get("analyze").unwrap())
            .await
            .unwrap()
            .unwrap();
        if t1.record.state == TaskState::Completed {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 1st replan succeeds (replan_count = 1, plan_version = 2)
    let (r1_status, r1_body) = send_req(
        &harness.base_url,
        Method::POST,
        &format!("/v1/plans/{}/replan", created.plan.plan_id),
        Some(json!({
            "failed_node_key": "analyze",
            "failure_reason": "transient failure"
        })),
    )
    .await;
    assert_eq!(r1_status, StatusCode::OK, "body={r1_body}");
    let r1: ExecutionPlanResponse = serde_json::from_value(r1_body).unwrap();
    assert_eq!(r1.plan.plan_version, 2);
    assert_eq!(r1.plan.replan_count, 1);
    assert!(r1.submitted_task_ids_by_node.contains_key("analyze_v2"));

    // 2nd replan exceeds max_replans=1 -> 409 PLAN_REPLAN_LIMIT_EXCEEDED
    let (r2_status, r2_body) = send_req(
        &harness.base_url,
        Method::POST,
        &format!("/v1/plans/{}/replan", created.plan.plan_id),
        Some(json!({
            "failed_node_key": "analyze_v2",
            "failure_reason": "second failure"
        })),
    )
    .await;
    assert_eq!(r2_status, StatusCode::CONFLICT);
    assert_eq!(r2_body["code"], "PLAN_REPLAN_LIMIT_EXCEEDED");

    // INV-05: Insert an OUTCOME_UNKNOWN effect in a fresh workflow and verify BLIND_RETRY_FORBIDDEN
    let wf2 = WorkflowId::from_uuid(Uuid::new_v4());
    let (_, b_wf2) = send_req(
        &harness.base_url,
        Method::POST,
        "/v1/plans",
        Some(
            serde_json::to_value(&CreatePlanRequest {
                goal: "inv05 check".into(),
                workflow_id: Some(wf2),
                planner_config: PlannerConfig {
                    max_replans: 2,
                    ..Default::default()
                },
                capability_ceiling: vec![],
                available_agent_ids: None,
                auto_execute: false,
            })
            .unwrap(),
        ),
    )
    .await;
    let p_wf2: ExecutionPlanResponse = serde_json::from_value(b_wf2).unwrap();

    // Create a task in wf2 with an outcome_unknown effect
    let t_unk = TaskId::from_uuid(Uuid::new_v4());
    let _rec = harness
        .store
        .submit_task(SubmitTaskParams {
            task_id: t_unk,
            workflow_id: wf2,
            agent_id: a1,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new("inv05-unk-task").unwrap(),
            request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: Default::default(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    let _ = harness
        .store
        .transition_task(t_unk, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    let _ = harness
        .store
        .transition_task(t_unk, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    let eff_id = EffectId::from_uuid(Uuid::new_v4());
    let eff = EffectRecord {
        effect_id: eff_id,
        task_id: t_unk,
        attempt_epoch: AttemptEpoch::new(1),
        capability: Capability::net_egress("api.example.com", WildcardPolicy::Deny).unwrap(),
        idempotency_key: IdempotencyKey::new("eff-unk-1").unwrap(),
        request_digest: ContentDigest::new("1".repeat(64)).unwrap(),
        status: EffectStatus::Pending,
        receipt_ref: None,
        resolution_source: None,
        updated_at: now,
    };
    harness.store.begin_effect(&eff, now).await.unwrap();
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

    let (inv_status, inv_body) = send_req(
        &harness.base_url,
        Method::POST,
        &format!("/v1/plans/{}/replan", p_wf2.plan.plan_id),
        Some(json!({
            "failed_node_key": "research",
            "failure_reason": "should be blocked by INV-05"
        })),
    )
    .await;
    assert_eq!(inv_status, StatusCode::CONFLICT, "body={inv_body}");
    assert_eq!(inv_body["code"], "BLIND_RETRY_FORBIDDEN");

    harness.stop().await;
}
