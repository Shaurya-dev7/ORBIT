//! Step 3 E2E Tests: One-Command Smart Goal Runner (`POST /v1/goals`, `GET /v1/goals`),
//! Agent Role Cards, Complexity Short-Circuit (`SingleAgentFastPath`), and idempotent
//! DAG Edge Auto-Context Injection (`_orbit_context` + >8 KiB artifact offload + taint join).

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{
    build_router, inject_dag_child_contexts, AppState, AuthConfig, AuthMode, OidcConfig,
    OpsRuntimeState,
};
use orbit_core::{
    AgentId, BudgetLimits, CapabilitySet, ContentDigest, IdempotencyKey, OrbitClock, PayloadRef,
    Role, TaintState, TenantId, TenantQuota, TenantRecord, TenantStatus, VirtualClock, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_state::{
    ArtifactStore, CreateApiKeyParams, DagNodeInsertParams, LocalArtifactStore, SqliteStore,
    StateStore, SubmitDagParams,
};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

struct TestHarness {
    _dir: TempDir,
    base_url: String,
    state: AppState,
    tenant_a: TenantId,
    tenant_a_key: String,
    tenant_b_key: String,
}

async fn setup_harness() -> TestHarness {
    let dir = TempDir::new().expect("tempdir");
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit_goals.db"), false)
            .await
            .expect("connect sqlite store"),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let now = OffsetDateTime::now_utc();
    let clock_dyn: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(now));
    let master_key = [0x42u8; 32];

    let tenant_a = TenantId::new("u_goal_tenant_a").expect("tenant a");
    let tenant_b = TenantId::new("u_goal_tenant_b").expect("tenant b");
    for (tid, name) in [(&tenant_a, "Goal Tenant A"), (&tenant_b, "Goal Tenant B")] {
        store
            .create_tenant(&TenantRecord {
                tenant_id: tid.clone(),
                display_name: name.to_string(),
                status: TenantStatus::Active,
                quota: TenantQuota::default(),
                created_at: now,
            })
            .await
            .expect("create tenant");
    }

    let mint_key = |tid: &TenantId, name: &str| {
        let store = Arc::clone(&store);
        let tid = tid.clone();
        let name = name.to_string();
        async move {
            let (raw, prefix, hash) = orbit_api::auth::generate_orbit_api_key();
            store
                .create_api_key(CreateApiKeyParams {
                    key_id: Uuid::new_v4(),
                    tenant_id: tid,
                    name,
                    key_prefix: prefix,
                    key_suffix: None,
                    encrypted_secret_blob: None,
                    key_hash_sha256: hash,
                    roles: vec![Role::Admin],
                    project_id: None,
                    expires_at: None,
                    created_at: now,
                })
                .await
                .expect("create key");
            raw
        }
    };
    let tenant_a_key = mint_key(&tenant_a, "key-a").await;
    let tenant_b_key = mint_key(&tenant_b, "key-b").await;

    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig::default(),
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .expect("llm gateway")
        .with_vault_master_key(Some(master_key))
        .with_artifacts(Arc::clone(&artifacts)),
    );
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_vault_master_key(Some(master_key)),
    );

    let state = AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(gateway),
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            worker_secret: None,
        },
        ui_dir: None,
        cors_origins: Vec::new(),
        draining: Arc::new(AtomicBool::new(false)),
        ops,
    };

    let router = build_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });

    TestHarness {
        _dir: dir,
        base_url: format!("http://{addr}"),
        state,
        tenant_a,
        tenant_a_key,
        tenant_b_key,
    }
}

async fn http_json(
    base_url: &str,
    method: Method,
    path: &str,
    bearer: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();
    let payload = body
        .map(|v| serde_json::to_vec(&v).unwrap())
        .unwrap_or_default();
    let req = Request::builder()
        .method(method)
        .uri(format!("{base_url}{path}"))
        .header("authorization", format!("Bearer {bearer}"))
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(payload)))
        .expect("build request");
    let resp = client.request(req).await.expect("http send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test]
async fn smart_goal_short_circuit_and_cross_tenant_isolation() {
    let h = setup_harness().await;
    let coder_id = Uuid::new_v4();

    // Register a specialist agent with a Role Card on Tenant A.
    let (status, reg_body) = http_json(
        &h.base_url,
        Method::POST,
        "/v1/agents",
        &h.tenant_a_key,
        Some(json!({
            "agent_id": coder_id,
            "version": "1.0.0",
            "name": "coder",
            "runtime": "python",
            "entrypoint": "coder:run",
            "capability_ceiling": [],
            "default_budget": {},
            "checkpoint_schema_version": 1,
            "description": "Writes clean Python utilities and unit tests",
            "skills": ["python", "coding"],
            "input_schema": { "type": "object", "properties": { "goal": { "type": "string" } } }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "register_agent: {reg_body}");
    assert_eq!(reg_body["skills"], json!(["python", "coding"]));
    assert_eq!(
        reg_body["description"],
        "Writes clean Python utilities and unit tests"
    );

    // Role card round-trips on GET /v1/agents.
    let (st, list_agents) =
        http_json(&h.base_url, Method::GET, "/v1/agents", &h.tenant_a_key, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        list_agents["agents"][0]["skills"],
        json!(["python", "coding"])
    );

    // POST /v1/goals short-circuits to SingleAgentFastPath without calling a planner LLM.
    let (st, goal_body) = http_json(
        &h.base_url,
        Method::POST,
        "/v1/goals",
        &h.tenant_a_key,
        Some(json!({
            "goal": "Write a python fibonacci script",
            "mode": "auto"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "run_goal: {goal_body}");
    assert_eq!(
        goal_body["routing_decision"]["kind"],
        "single_agent_fast_path"
    );
    assert_eq!(
        goal_body["routing_decision"]["agent_id"],
        coder_id.to_string()
    );
    assert!(goal_body["root_task_id"].is_string());
    assert_eq!(goal_body["tenant_id"], h.tenant_a.as_str());

    let goal_id = goal_body["goal_id"].as_str().expect("goal_id");

    // Tenant A can list and fetch its goal.
    let (st, get_a) = http_json(
        &h.base_url,
        Method::GET,
        &format!("/v1/goals/{goal_id}"),
        &h.tenant_a_key,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "get_goal A: {get_a}");
    assert_eq!(get_a["goal_id"], goal_id);

    // Tenant B is strictly isolated: 404 on GET /v1/goals/{goal_id} and empty GET /v1/goals.
    let (st, _) = http_json(
        &h.base_url,
        Method::GET,
        &format!("/v1/goals/{goal_id}"),
        &h.tenant_b_key,
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::NOT_FOUND,
        "tenant B must not see tenant A goal"
    );

    let (st, list_b) =
        http_json(&h.base_url, Method::GET, "/v1/goals", &h.tenant_b_key, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_b["goals"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn dag_edge_auto_context_injection_offloads_large_output_and_is_idempotent() {
    let h = setup_harness().await;
    let now = OffsetDateTime::now_utc();
    let researcher_id = AgentId::from_uuid(Uuid::new_v4());
    let coder_id = AgentId::from_uuid(Uuid::new_v4());

    for (aid, name) in [(researcher_id, "researcher"), (coder_id, "coder")] {
        h.state
            .store
            .register_agent(&orbit_core::AgentSpec {
                agent_id: aid,
                version: "1.0.0".to_string(),
                name: name.to_string(),
                runtime: "python".to_string(),
                entrypoint: format!("{name}:run"),
                capability_ceiling: CapabilitySet::new(),
                default_budget: BudgetLimits::default(),
                checkpoint_schema_version: 1,
                status: orbit_core::AgentStatus::Active,
                created_at: now,
            })
            .await
            .expect("register agent");
        h.state
            .store
            .set_agent_tenant(aid, "1.0.0", &h.tenant_a)
            .await
            .expect("set agent tenant");
    }

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let d1 = ContentDigest::new(hex::encode(Sha256::digest(b"dag-research-1"))).unwrap();
    let d2 = ContentDigest::new(hex::encode(Sha256::digest(b"dag-code-1"))).unwrap();
    let dag = h
        .state
        .store
        .submit_dag(SubmitDagParams {
            workflow_id: wf_id,
            failure_policy: orbit_core::DagFailurePolicy::FailFast,
            nodes: vec![
                DagNodeInsertParams {
                    task_id: orbit_core::TaskId::from_uuid(Uuid::new_v4()),
                    node_key: "research".to_string(),
                    agent_id: researcher_id,
                    agent_version: "1.0.0".to_string(),
                    priority: "normal".to_string(),
                    idempotency_key: IdempotencyKey::new("dag-research-1").unwrap(),
                    request_digest: d1,
                    input_json: json!({ "prompt": "Gather specs" }),
                    depends_on: Vec::new(),
                    requested_caps: CapabilitySet::new(),
                    budget_limits: BudgetLimits::default(),
                    deadline_at: None,
                    required_tags: Vec::new(),
                },
                DagNodeInsertParams {
                    task_id: orbit_core::TaskId::from_uuid(Uuid::new_v4()),
                    node_key: "code".to_string(),
                    agent_id: coder_id,
                    agent_version: "1.0.0".to_string(),
                    priority: "normal".to_string(),
                    idempotency_key: IdempotencyKey::new("dag-code-1").unwrap(),
                    request_digest: d2,
                    input_json: json!({ "prompt": "Implement specs" }),
                    depends_on: vec!["research".to_string()],
                    requested_caps: CapabilitySet::new(),
                    budget_limits: BudgetLimits::default(),
                    deadline_at: None,
                    required_tags: Vec::new(),
                },
            ],
            traceparent: None,
            now,
        })
        .await
        .expect("submit dag");

    let research_tid = dag.task_ids_by_node["research"];
    let code_tid = dag.task_ids_by_node["code"];

    // Mark research task tainted (untrusted external) & complete it with >8 KiB output.
    let big_text = "R".repeat(10 * 1024);
    h.state
        .store
        .update_task_taint(
            research_tid,
            &TaintState::Tainted {
                sources: vec!["external_web".to_string()],
            },
            now,
        )
        .await
        .expect("taint research task");
    h.state
        .store
        .transition_task(
            research_tid,
            orbit_core::TaskTransitionTrigger::Dispatched,
            None,
            now,
        )
        .await
        .expect("dispatch research");
    let res_task = h
        .state
        .store
        .get_task(research_tid)
        .await
        .unwrap()
        .unwrap();
    h.state
        .store
        .complete_task_fenced(
            research_tid,
            res_task.record.attempt_epoch,
            json!({ "findings": big_text }),
            now,
        )
        .await
        .expect("complete research");

    // First injection applies _orbit_context with artifact offload + monotonic taint.
    let count_1 = inject_dag_child_contexts(&h.state, wf_id, now)
        .await
        .expect("inject 1");
    assert_eq!(count_1, 1);

    let child = h.state.store.get_task(code_tid).await.unwrap().unwrap();
    assert!(
        child.taint_state.is_tainted(),
        "child must inherit parent untrusted_external taint"
    );
    let ctx = child
        .input_json
        .get("_orbit_context")
        .expect("_orbit_context injected");
    let parent_entry = &ctx["parents"][0];
    assert_eq!(parent_entry["node_key"], "research");
    assert!(
        parent_entry["artifact_ref"].is_string(),
        "large >8 KiB output must be offloaded to artifact store"
    );
    assert!(parent_entry["preview"].is_string());

    // Confirm artifact bytes are actually stored.
    let digest_hex = parent_entry["artifact_ref"].as_str().unwrap();
    let digest = ContentDigest::new(digest_hex.to_string()).expect("valid digest");
    let fetched = h
        .state
        .artifacts
        .get_bytes(&PayloadRef::Blob {
            digest,
            byte_len: parent_entry["size_bytes"].as_u64().unwrap(),
            media_type: "application/octet-stream".to_string(),
        })
        .await
        .expect("fetch offloaded artifact");
    assert!(fetched.len() > 8 * 1024);

    // Second injection is strictly idempotent (returns 0).
    let count_2 = inject_dag_child_contexts(&h.state, wf_id, now)
        .await
        .expect("inject 2");
    assert_eq!(count_2, 0, "repeat injection must be idempotent");
}
