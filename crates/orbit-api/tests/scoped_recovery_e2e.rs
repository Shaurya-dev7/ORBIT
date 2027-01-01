//! End-to-end verification suite for Feature 1 Phase F1.3:
//! - Test 1: Lancet selective revert preserves sibling work
//! - Test 2: Sibling dependency conflict catch (`409 RECOVERY_DEPENDENCY_CONFLICT` + `skip_conflicted_files`)
//! - Test 3: Irreversible external effect honesty wall (`409 RECOVERY_IRREVERSIBLE_BLOCKED` + partial ack)
//! - Test 4: Deterministic LIFO Saga compensation (zero LLM calls)
//! - Test 5: Honest 3-mode replay (`forensic_inspect`, `recorded_replay`, `hybrid_fork`)

use std::sync::{Arc, Mutex};

use axum::{routing::post, Json, Router};
use base64::Engine as _;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState};
use orbit_core::{
    sha256_hex, AgentId, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant, CheckpointKind,
    CheckpointRecord, ContentDigest, EffectId, EffectRecord, EffectReversibilityClass,
    EffectTransition, GrantId, HonestReplayMode, IdempotencyKey, NanoUsd, PayloadRef,
    RecoveryPlanStatus, RecoveryScope, SandboxEnforcementTier, StepKey, TaskId,
    TaskTransitionTrigger, ToolKind, ToolReplayPolicy, ToolSideEffectClass, ToolTrustLevel,
    WildcardPolicy, WorkflowId, WorkspaceEnforcementPolicy, WorkspacePatchOp,
};
use orbit_gateway::{SecretVault, ToolGateway, ToolGatewayConfig};
use orbit_protocol::{
    ApiErrorResponse, ExecuteRecoveryRequest, ExecuteRecoveryResponse, HonestReplayRequest,
    HonestReplayResponse, ListRecoveryExecutionsResponse, ListWorkspaceFilesResponse,
    RecoveryPreviewRequest, RecoveryPreviewResponse, RegisterAgentRequest,
    RegisterSagaCompensatorRequest, RegisterToolRequest, RegisterWorkspaceRequest,
    SagaCompensatorDto, WorkspaceCommitRequest, WorkspaceCommitResponse, WorkspaceDto,
    WorkspaceReadRequest, WorkspaceReadResponse,
};
use orbit_state::{LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use tempfile::TempDir;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type HttpClient = Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>;

fn find_mock_worker_bin() -> std::path::PathBuf {
    let name = if cfg!(windows) {
        "orbit_mock_worker.exe"
    } else {
        "orbit_mock_worker"
    };
    let cur = std::env::current_exe().unwrap();
    for ancestor in cur.ancestors() {
        let candidate = ancestor.join(name);
        if candidate.exists() {
            return candidate;
        }
    }
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("debug")
        .join(name)
}

async fn http_json<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
    client: &HttpClient,
    method: Method,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&Req>,
) -> (StatusCode, Resp) {
    let mut builder = Request::builder().method(method).uri(url);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let payload = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(serde_json::to_vec(b).unwrap()))
    } else {
        Full::new(Bytes::new())
    };
    let resp = client
        .request(builder.body(payload).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "valid JSON (status={status}): {e}; body={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

fn upsert_op(rel_path: &str, content: &str) -> WorkspacePatchOp {
    let bytes = content.as_bytes();
    WorkspacePatchOp::Upsert {
        rel_path: rel_path.to_string(),
        content_sha256: ContentDigest::new(sha256_hex(bytes)).unwrap(),
        byte_len: bytes.len() as u64,
        content_base64: Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
    }
}

struct TestHarness {
    _dir: TempDir,
    store: Arc<dyn StateStore>,
    tool_gateway: Arc<ToolGateway<dyn StateStore>>,
    client: HttpClient,
    base_url: String,
    shutdown: CancellationToken,
    srv: tokio::task::JoinHandle<()>,
}

async fn spawn_server() -> TestHarness {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(dir.path()));
    let vault = Arc::new(SecretVault::new());
    let tool_gateway = Arc::new(
        ToolGateway::new(
            Arc::clone(&store),
            Arc::clone(&artifacts),
            vault,
            ToolGatewayConfig::default(),
        )
        .unwrap(),
    );
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let cfg = SupervisorConfig::new(find_mock_worker_bin(), ipc_addr);
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: None,
        tool_gateway: Some(Arc::clone(&tool_gateway)),
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: orbit_api::AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: Arc::new(orbit_api::OpsRuntimeState::default()),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let srv_shut = shutdown.clone();
    let srv = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { srv_shut.cancelled().await })
            .await
            .unwrap();
    });
    TestHarness {
        _dir: dir,
        store,
        tool_gateway,
        client: Client::builder(TokioExecutor::new()).build_http(),
        base_url: format!("http://{addr}"),
        shutdown,
        srv,
    }
}

async fn setup_agent_and_ws(
    h: &TestHarness,
    repo_dir: &std::path::Path,
) -> (AgentId, WorkflowId, WorkspaceDto) {
    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let req = RegisterAgentRequest {
        agent_id,
        name: "recovery-agent".to_string(),
        version: "1.0.0".to_string(),
        runtime: "python".to_string(),
        entrypoint: "agent.py".to_string(),
        capability_ceiling: vec![
            orbit_protocol::CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::fs_read("/src/*", WildcardPolicy::Deny).unwrap(),
                expires_at: now + TimeDuration::hours(2),
                bound_params: Default::default(),
            },
            orbit_protocol::CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::fs_write("/src/*", WildcardPolicy::Deny).unwrap(),
                expires_at: now + TimeDuration::hours(2),
                bound_params: Default::default(),
            },
            orbit_protocol::CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::mcp_tool("git", "*", WildcardPolicy::AllowExplicit)
                    .unwrap(),
                expires_at: now + TimeDuration::hours(2),
                bound_params: Default::default(),
            },
            orbit_protocol::CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap(),
                expires_at: now + TimeDuration::hours(2),
                bound_params: Default::default(),
            },
        ],
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        description: "F1.3 agent".into(),
        skills: vec![],
        input_schema: None,
        output_schema: None,
    };
    let (st, _): (StatusCode, orbit_protocol::AgentResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/agents", h.base_url),
        &[],
        Some(&req),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    h.store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let (st, ws): (StatusCode, WorkspaceDto) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/workspaces", h.base_url),
        &[],
        Some(&RegisterWorkspaceRequest {
            name: "f13-repo".into(),
            root_path: repo_dir.to_string_lossy().to_string(),
            project_id: None,
            enforcement_policy: WorkspaceEnforcementPolicy::AllowDevFallback,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    (agent_id, wf_id, ws)
}

async fn spawn_task(
    h: &TestHarness,
    wf_id: WorkflowId,
    agent_id: AgentId,
    key: &str,
) -> (TaskId, AttemptEpoch) {
    let now = OffsetDateTime::now_utc();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let mut caps = orbit_core::CapabilitySet::new();
    for cap in [
        Capability::fs_read("/src/*", WildcardPolicy::Deny).unwrap(),
        Capability::fs_write("/src/*", WildcardPolicy::Deny).unwrap(),
        Capability::mcp_tool("git", "*", WildcardPolicy::AllowExplicit).unwrap(),
        Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap(),
    ] {
        caps.insert(CapabilityGrant::new(
            GrantId::from_uuid(Uuid::new_v4()),
            cap,
            now + TimeDuration::hours(1),
        ))
        .unwrap();
    }
    h.store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new(key).unwrap(),
            request_digest: ContentDigest::new(sha256_hex(key.as_bytes())).unwrap(),
            input_json: serde_json::json!({}),
            requested_caps: caps,
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    h.store
        .transition_task(task_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    let d = h
        .store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    (task_id, d.attempt_epoch)
}

async fn ws_read_commit(
    h: &TestHarness,
    ws_id: orbit_core::WorkspaceId,
    task_id: TaskId,
    epoch: AttemptEpoch,
    read_paths: &[&str],
    ops: Vec<WorkspacePatchOp>,
) {
    let tid = task_id.to_string();
    let ep = epoch.to_string();
    let hdrs = [
        ("x-orbit-task-id", tid.as_str()),
        ("x-orbit-attempt-epoch", ep.as_str()),
    ];
    for p in read_paths {
        let (st, _): (StatusCode, WorkspaceReadResponse) = http_json(
            &h.client,
            Method::POST,
            &format!("{}/v1/workspaces/{ws_id}/read", h.base_url),
            &hdrs,
            Some(&WorkspaceReadRequest {
                rel_path: (*p).into(),
                attempt_epoch: Some(epoch),
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, _): (StatusCode, WorkspaceCommitResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/workspaces/{ws_id}/commit", h.base_url),
        &hdrs,
        Some(&WorkspaceCommitRequest {
            attempt_epoch: epoch,
            sandbox_enforcement_tier: SandboxEnforcementTier::UnenforcedDev,
            ops,
            base_tree_sha: None,
            post_tree_sha: None,
            diff_text: None,
            reservation_ttl_secs: Some(15),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn test_1_lancet_selective_revert_preserves_sibling_work() {
    let h = spawn_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    std::fs::write(repo_dir.path().join("src/a.rs"), "a_v1\n").unwrap();
    std::fs::write(repo_dir.path().join("src/b.rs"), "b_v1\n").unwrap();
    let (agent_id, wf_id, ws) = setup_agent_and_ws(&h, repo_dir.path()).await;

    let (seed, se) = spawn_task(&h, wf_id, agent_id, "seed-1").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        seed,
        se,
        &[],
        vec![
            upsert_op("src/a.rs", "a_v1\n"),
            upsert_op("src/b.rs", "b_v1\n"),
        ],
    )
    .await;

    // Agent A edits a.rs and creates temp.rs
    let (task_a, ea) = spawn_task(&h, wf_id, agent_id, "task-a-1").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        task_a,
        ea,
        &["src/a.rs"],
        vec![
            upsert_op("src/a.rs", "a_v2_by_A\n"),
            upsert_op("src/temp.rs", "temp_by_A\n"),
        ],
    )
    .await;

    // Sibling Agent B edits b.rs
    let (task_b, eb) = spawn_task(&h, wf_id, agent_id, "task-b-1").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        task_b,
        eb,
        &["src/b.rs"],
        vec![upsert_op("src/b.rs", "b_v2_by_B\n")],
    )
    .await;

    // Preview & revert Agent A
    let (st, prev): (StatusCode, RecoveryPreviewResponse) = http_json(
        &h.client,
        Method::POST,
        &format!(
            "{}/v1/workspaces/{}/recover/preview",
            h.base_url, ws.workspace_id
        ),
        &[],
        Some(&RecoveryPreviewRequest {
            target_task_id: task_a,
            scope: RecoveryScope::Full,
            acknowledge_irreversible_effects: false,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev.preview.status, RecoveryPlanStatus::Ready);

    let (st, rev): (StatusCode, ExecuteRecoveryResponse) = http_json(
        &h.client,
        Method::POST,
        &format!(
            "{}/v1/workspaces/{}/recover/revert",
            h.base_url, ws.workspace_id
        ),
        &[],
        Some(&ExecuteRecoveryRequest {
            target_task_id: task_a,
            scope: RecoveryScope::Full,
            acknowledge_irreversible_effects: false,
            skip_conflicted_files: false,
            run_saga_compensations: false,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(rev.badges.contains(&"REVERTED_LOCAL".to_string()));
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/a.rs")).unwrap(),
        "a_v1\n"
    );
    assert!(!repo_dir.path().join("src/temp.rs").exists());
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/b.rs")).unwrap(),
        "b_v2_by_B\n"
    );

    // File version bumped monotonically (a.rs v2 -> v3)
    let (_, files): (StatusCode, ListWorkspaceFilesResponse) = http_json::<(), _>(
        &h.client,
        Method::GET,
        &format!("{}/v1/workspaces/{}/files", h.base_url, ws.workspace_id),
        &[],
        None,
    )
    .await;
    let a_file = files
        .files
        .iter()
        .find(|f| f.rel_path == "src/a.rs")
        .unwrap();
    assert_eq!(a_file.file_version, 3);

    // Audit row persisted
    let (_, execs): (StatusCode, ListRecoveryExecutionsResponse) = http_json::<(), _>(
        &h.client,
        Method::GET,
        &format!(
            "{}/v1/recovery/executions?workspace_id={}",
            h.base_url, ws.workspace_id
        ),
        &[],
        None,
    )
    .await;
    assert_eq!(execs.executions.len(), 1);

    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn test_2_sibling_dependency_conflict_catch() {
    let h = spawn_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    let (agent_id, wf_id, ws) = setup_agent_and_ws(&h, repo_dir.path()).await;

    let (seed, se) = spawn_task(&h, wf_id, agent_id, "seed-2").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        seed,
        se,
        &[],
        vec![
            upsert_op("src/shared.rs", "s_v1\n"),
            upsert_op("src/solo.rs", "solo_v1\n"),
        ],
    )
    .await;

    let (task_a, ea) = spawn_task(&h, wf_id, agent_id, "task-a-2").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        task_a,
        ea,
        &["src/shared.rs", "src/solo.rs"],
        vec![
            upsert_op("src/shared.rs", "s_v2_A\n"),
            upsert_op("src/solo.rs", "solo_v2_A\n"),
        ],
    )
    .await;

    let (task_b, eb) = spawn_task(&h, wf_id, agent_id, "task-b-2").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        task_b,
        eb,
        &["src/shared.rs"],
        vec![upsert_op("src/shared.rs", "s_v3_B\n")],
    )
    .await;

    // Blind revert -> 409 RECOVERY_DEPENDENCY_CONFLICT
    let (st, err): (StatusCode, ApiErrorResponse) = http_json(
        &h.client,
        Method::POST,
        &format!(
            "{}/v1/workspaces/{}/recover/revert",
            h.base_url, ws.workspace_id
        ),
        &[],
        Some(&ExecuteRecoveryRequest {
            target_task_id: task_a,
            scope: RecoveryScope::Full,
            acknowledge_irreversible_effects: false,
            skip_conflicted_files: false,
            run_saga_compensations: false,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err.code, "RECOVERY_DEPENDENCY_CONFLICT");
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/shared.rs")).unwrap(),
        "s_v3_B\n"
    );

    // skip_conflicted_files: true reverts solo.rs while leaving shared.rs untouched
    let (st, partial): (StatusCode, ExecuteRecoveryResponse) = http_json(
        &h.client,
        Method::POST,
        &format!(
            "{}/v1/workspaces/{}/recover/revert",
            h.base_url, ws.workspace_id
        ),
        &[],
        Some(&ExecuteRecoveryRequest {
            target_task_id: task_a,
            scope: RecoveryScope::Full,
            acknowledge_irreversible_effects: false,
            skip_conflicted_files: true,
            run_saga_compensations: false,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(partial.skipped_dependency_conflicts.len(), 1);
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/solo.rs")).unwrap(),
        "solo_v1\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/shared.rs")).unwrap(),
        "s_v3_B\n"
    );

    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn test_3_irreversible_external_effect_honesty_wall() {
    let h = spawn_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    let (agent_id, wf_id, ws) = setup_agent_and_ws(&h, repo_dir.path()).await;

    let (seed, se) = spawn_task(&h, wf_id, agent_id, "seed-3").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        seed,
        se,
        &[],
        vec![upsert_op("src/a.rs", "a_v1\n")],
    )
    .await;

    let (task_a, ea) = spawn_task(&h, wf_id, agent_id, "task-a-3").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        task_a,
        ea,
        &["src/a.rs"],
        vec![upsert_op("src/a.rs", "a_v2\n")],
    )
    .await;

    // Record an OutcomeUnknown external effect (email.send) on task A
    let now = OffsetDateTime::now_utc();
    let eff = EffectRecord::new(
        EffectId::from_uuid(Uuid::new_v4()),
        task_a,
        ea,
        Capability::mcp_tool("mail", "send", WildcardPolicy::Deny).unwrap(),
        IdempotencyKey::new("mail-1").unwrap(),
        ContentDigest::new(sha256_hex(b"mail")).unwrap(),
        now,
    );
    h.store.begin_effect(&eff, now).await.unwrap();
    h.store
        .transition_effect(
            eff.effect_id,
            Some(ea),
            EffectTransition::MarkOutcomeUnknown,
            now,
        )
        .await
        .unwrap();

    // Full scope -> 409 RECOVERY_IRREVERSIBLE_BLOCKED
    let (st, err): (StatusCode, ApiErrorResponse) = http_json(
        &h.client,
        Method::POST,
        &format!(
            "{}/v1/workspaces/{}/recover/revert",
            h.base_url, ws.workspace_id
        ),
        &[],
        Some(&ExecuteRecoveryRequest {
            target_task_id: task_a,
            scope: RecoveryScope::Full,
            acknowledge_irreversible_effects: true,
            skip_conflicted_files: false,
            run_saga_compensations: false,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err.code, "RECOVERY_IRREVERSIBLE_BLOCKED");

    // LocalWorkspaceOnly + acknowledge -> reverts a.rs and reports irreversible effect verbatim
    let (st, ok): (StatusCode, ExecuteRecoveryResponse) = http_json(
        &h.client,
        Method::POST,
        &format!(
            "{}/v1/workspaces/{}/recover/revert",
            h.base_url, ws.workspace_id
        ),
        &[],
        Some(&ExecuteRecoveryRequest {
            target_task_id: task_a,
            scope: RecoveryScope::LocalWorkspaceOnly,
            acknowledge_irreversible_effects: true,
            skip_conflicted_files: false,
            run_saga_compensations: false,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ok.badges.contains(&"REVERTED_LOCAL".to_string()));
    assert!(ok.badges.contains(&"IRREVERSIBLE_EXTERNAL".to_string()));
    assert_eq!(ok.untouched_irreversible_effects.len(), 1);
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/a.rs")).unwrap(),
        "a_v1\n"
    );

    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn test_4_deterministic_lifo_saga_compensation_zero_llm() {
    let h = spawn_server().await;
    let repo_dir = TempDir::new().unwrap();
    let (agent_id, wf_id, ws) = setup_agent_and_ws(&h, repo_dir.path()).await;

    // Spin up mock HTTP tool server recording call order
    let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let c1 = Arc::clone(&calls);
    let c2 = Arc::clone(&calls);
    let mock_app = Router::new()
        .route(
            "/delete_branch",
            post(move || {
                let c = Arc::clone(&c1);
                async move {
                    c.lock().unwrap().push("delete_branch".to_string());
                    Json(serde_json::json!({"ok": true}))
                }
            }),
        )
        .route(
            "/close_pr",
            post(move || {
                let c = Arc::clone(&c2);
                async move {
                    c.lock().unwrap().push("close_pr".to_string());
                    Json(serde_json::json!({"ok": true}))
                }
            }),
        );
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_shut = CancellationToken::new();
    let ms = mock_shut.clone();
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app)
            .with_graceful_shutdown(async move { ms.cancelled().await })
            .await;
    });

    // Register compensator tools in ToolGateway
    for name in ["delete_branch", "close_pr"] {
        let (st, _): (StatusCode, orbit_protocol::ToolResponse) = http_json(
            &h.client,
            Method::POST,
            &format!("{}/v1/tools", h.base_url),
            &[],
            Some(&RegisterToolRequest {
                tool_id: None,
                name: format!("git.{name}"),
                description: format!("compensator {name}"),
                kind: ToolKind::Http,
                endpoint_url: Some(format!("http://{mock_addr}/{name}")),
                root_dir: None,
                input_schema: serde_json::json!({"type": "object"}),
                pinned_definition_digest: None,
                side_effect_class: ToolSideEffectClass::Mutating,
                default_replay_policy: ToolReplayPolicy::Live,
                trust_level: ToolTrustLevel::Trusted,
                timeout_ms: 5000,
                sandbox_policy: None,
                wasm_bytes_base64: None,
            }),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    // Register deterministic compensator contracts via API
    for (orig, comp) in [
        ("create_branch", "git.delete_branch"),
        ("open_pr", "git.close_pr"),
    ] {
        let (st, _): (StatusCode, SagaCompensatorDto) = http_json(
            &h.client,
            Method::POST,
            &format!("{}/v1/tools/{orig}/compensator", h.base_url),
            &[],
            Some(&RegisterSagaCompensatorRequest {
                compensator_tool_id: comp.into(),
                arg_mapping_json: serde_json::json!({}),
                reversibility_class: EffectReversibilityClass::CompensatableSaga,
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    let (task_a, ea) = spawn_task(&h, wf_id, agent_id, "saga-task").await;
    let t0 = OffsetDateTime::now_utc();
    for (idx, tool) in ["create_branch", "open_pr"].iter().enumerate() {
        let ts = t0 + TimeDuration::milliseconds(idx as i64 * 10);
        let eff = EffectRecord::new(
            EffectId::from_uuid(Uuid::new_v4()),
            task_a,
            ea,
            Capability::mcp_tool("git", *tool, WildcardPolicy::Deny).unwrap(),
            IdempotencyKey::new(format!("saga-{idx}")).unwrap(),
            ContentDigest::new(sha256_hex(tool.as_bytes())).unwrap(),
            ts,
        );
        h.store.begin_effect(&eff, ts).await.unwrap();
        h.store
            .transition_effect(
                eff.effect_id,
                Some(ea),
                EffectTransition::MarkSucceeded {
                    receipt_ref: Some(PayloadRef::Inline {
                        media_type: "application/json".into(),
                        body: "{}".into(),
                    }),
                },
                ts,
            )
            .await
            .unwrap();
    }

    let (st, resp): (StatusCode, ExecuteRecoveryResponse) = http_json(
        &h.client,
        Method::POST,
        &format!(
            "{}/v1/workspaces/{}/recover/revert",
            h.base_url, ws.workspace_id
        ),
        &[],
        Some(&ExecuteRecoveryRequest {
            target_task_id: task_a,
            scope: RecoveryScope::Full,
            acknowledge_irreversible_effects: false,
            skip_conflicted_files: false,
            run_saga_compensations: true,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(resp.badges.contains(&"COMPENSATED_SAGA".to_string()));
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["close_pr".to_string(), "delete_branch".to_string()],
        "compensators MUST execute in strict reverse LIFO order"
    );

    let _ = &h.tool_gateway;
    mock_shut.cancel();
    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn test_5_honest_3_mode_replay_forensic_recorded_and_hybrid_fork() {
    let h = spawn_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    std::fs::write(repo_dir.path().join("src/app.rs"), "pub fn main() {}\n").unwrap();
    let (agent_id, wf_id, ws) = setup_agent_and_ws(&h, repo_dir.path()).await;
    let (task_a, ea) = spawn_task(&h, wf_id, agent_id, "replay-src").await;

    // Add 1 checkpoint & 1 succeeded external effect on source task
    let now = OffsetDateTime::now_utc();
    let cp = CheckpointRecord {
        task_id: task_a,
        attempt_epoch: ea,
        step_key: StepKey::new("step-1").unwrap(),
        kind: CheckpointKind::ToolResponse,
        schema_version: 1,
        payload_digest: ContentDigest::new(sha256_hex(br#"{"ok":true}"#)).unwrap(),
        request_digest: Some(ContentDigest::new(sha256_hex(b"in")).unwrap()),
        payload_ref: PayloadRef::Inline {
            media_type: "application/json".into(),
            body: r#"{"ok":true}"#.into(),
        },
        cost_nano_usd: NanoUsd::ZERO,
        created_at: now,
    };
    h.store.commit_checkpoint(&cp, now).await.unwrap();
    let eff = EffectRecord::new(
        EffectId::from_uuid(Uuid::new_v4()),
        task_a,
        ea,
        Capability::mcp_tool("hook", "post", WildcardPolicy::Deny).unwrap(),
        IdempotencyKey::new("hook-1").unwrap(),
        ContentDigest::new(sha256_hex(b"hook")).unwrap(),
        now,
    );
    h.store.begin_effect(&eff, now).await.unwrap();
    h.store
        .transition_effect(
            eff.effect_id,
            Some(ea),
            EffectTransition::MarkSucceeded {
                receipt_ref: Some(PayloadRef::Inline {
                    media_type: "application/json".into(),
                    body: "{}".into(),
                }),
            },
            now,
        )
        .await
        .unwrap();

    // 1. forensic_inspect (zero external IO)
    let (st, forensic): (StatusCode, HonestReplayResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_a}/replay/honest", h.base_url),
        &[],
        Some(&HonestReplayRequest {
            mode: HonestReplayMode::ForensicInspect,
            workspace_id: Some(ws.workspace_id),
            fork_after_step: None,
            expected_base_tree_sha: None,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(forensic.zero_external_io);
    let base_sha = forensic.base_tree_sha.clone().unwrap();

    // 2. recorded_replay verifies base_tree_sha & fails closed on mismatch
    let (st, mismatch): (StatusCode, ApiErrorResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_a}/replay/honest", h.base_url),
        &[],
        Some(&HonestReplayRequest {
            mode: HonestReplayMode::RecordedReplay,
            workspace_id: Some(ws.workspace_id),
            fork_after_step: None,
            expected_base_tree_sha: Some(ContentDigest::new(sha256_hex(b"wrong")).unwrap()),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(mismatch.code, "REPLAY_WORKSPACE_BASE_MISMATCH");

    let (st, rec): (StatusCode, HonestReplayResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_a}/replay/honest", h.base_url),
        &[],
        Some(&HonestReplayRequest {
            mode: HonestReplayMode::RecordedReplay,
            workspace_id: Some(ws.workspace_id),
            fork_after_step: None,
            expected_base_tree_sha: Some(base_sha.clone()),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(rec.zero_external_io);
    assert_eq!(rec.replayed_steps, vec!["step-1".to_string()]);

    // 3. hybrid_fork creates forked_task_id and marks committed effects ALREADY_COMMITTED_SKIPPED
    let (st, fork): (StatusCode, HonestReplayResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_a}/replay/honest", h.base_url),
        &[],
        Some(&HonestReplayRequest {
            mode: HonestReplayMode::HybridFork,
            workspace_id: Some(ws.workspace_id),
            fork_after_step: Some("step-1".into()),
            expected_base_tree_sha: Some(base_sha),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(fork.forked_task_id.is_some());
    assert_eq!(fork.skipped_committed_effects.len(), 1);
    assert_eq!(
        fork.skipped_committed_effects[0]["status"],
        "ALREADY_COMMITTED_SKIPPED"
    );

    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn test_6_high3_zero_saga_calls_on_dependency_conflict() {
    let h = spawn_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    let (agent_id, wf_id, ws) = setup_agent_and_ws(&h, repo_dir.path()).await;

    let saga_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sh = Arc::clone(&saga_hits);
    let mock_app = Router::new().route(
        "/undo_op",
        post(move || {
            let s = Arc::clone(&sh);
            async move {
                s.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Json(serde_json::json!({"ok": true}))
            }
        }),
    );
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_shut = CancellationToken::new();
    let ms = mock_shut.clone();
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app)
            .with_graceful_shutdown(async move { ms.cancelled().await })
            .await;
    });

    let (st, _): (StatusCode, orbit_protocol::ToolResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tools", h.base_url),
        &[],
        Some(&RegisterToolRequest {
            tool_id: None,
            name: "git.undo_op".into(),
            description: "undo".into(),
            kind: ToolKind::Http,
            endpoint_url: Some(format!("http://{mock_addr}/undo_op")),
            root_dir: None,
            input_schema: serde_json::json!({"type": "object"}),
            pinned_definition_digest: None,
            side_effect_class: ToolSideEffectClass::Mutating,
            default_replay_policy: ToolReplayPolicy::Live,
            trust_level: ToolTrustLevel::Trusted,
            timeout_ms: 5000,
            sandbox_policy: None,
            wasm_bytes_base64: None,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _): (StatusCode, SagaCompensatorDto) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tools/do_op/compensator", h.base_url),
        &[],
        Some(&RegisterSagaCompensatorRequest {
            compensator_tool_id: "git.undo_op".into(),
            arg_mapping_json: serde_json::json!({}),
            reversibility_class: EffectReversibilityClass::CompensatableSaga,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (seed, se) = spawn_task(&h, wf_id, agent_id, "h3-seed").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        seed,
        se,
        &[],
        vec![upsert_op("src/shared.rs", "v1\n")],
    )
    .await;

    let (task_a, ea) = spawn_task(&h, wf_id, agent_id, "h3-a").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        task_a,
        ea,
        &["src/shared.rs"],
        vec![upsert_op("src/shared.rs", "v2_a\n")],
    )
    .await;
    let now = OffsetDateTime::now_utc();
    let eff = EffectRecord::new(
        EffectId::from_uuid(Uuid::new_v4()),
        task_a,
        ea,
        Capability::mcp_tool("git", "do_op", WildcardPolicy::Deny).unwrap(),
        IdempotencyKey::new("h3-eff").unwrap(),
        ContentDigest::new(sha256_hex(b"do_op")).unwrap(),
        now,
    );
    h.store.begin_effect(&eff, now).await.unwrap();
    h.store
        .transition_effect(
            eff.effect_id,
            Some(ea),
            EffectTransition::MarkSucceeded { receipt_ref: None },
            now,
        )
        .await
        .unwrap();

    // Sibling B modifies shared.rs -> conflict
    let (task_b, eb) = spawn_task(&h, wf_id, agent_id, "h3-b").await;
    ws_read_commit(
        &h,
        ws.workspace_id,
        task_b,
        eb,
        &["src/shared.rs"],
        vec![upsert_op("src/shared.rs", "v3_b\n")],
    )
    .await;

    let (st, err): (StatusCode, ApiErrorResponse) = http_json(
        &h.client,
        Method::POST,
        &format!(
            "{}/v1/workspaces/{}/recover/revert",
            h.base_url, ws.workspace_id
        ),
        &[],
        Some(&ExecuteRecoveryRequest {
            target_task_id: task_a,
            scope: RecoveryScope::Full,
            acknowledge_irreversible_effects: false,
            skip_conflicted_files: false,
            run_saga_compensations: true,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err.code, "RECOVERY_DEPENDENCY_CONFLICT");
    assert_eq!(
        saga_hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "ZERO Saga compensators may fire when revert fails with RECOVERY_DEPENDENCY_CONFLICT"
    );

    mock_shut.cancel();
    h.shutdown.cancel();
    let _ = h.srv.await;
}
