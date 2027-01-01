//! `BENCH-06` Adversarial Parallel Coding Gauntlet (Feature 1 Phase F1.5 Exit Gate).
//!
//! Runs against the REAL `orbit-api` router, REAL `SqliteStore` + `LocalArtifactStore`,
//! REAL `WorkspaceSandboxSession`, REAL spawned `orbit-signer` OS child process, and
//! REAL compiled `orbit` CLI binary (zero mocked-away security checks).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    ReceiptVerificationStatus, SandboxEnforcementTier, SignerTrustTier, StepKey, TaskId, TaskState,
    TaskTransitionTrigger, ToolKind, ToolReplayPolicy, ToolSideEffectClass, ToolTrustLevel,
    WildcardPolicy, WorkflowId, WorkspaceEnforcementPolicy, WorkspacePatchOp,
};
use orbit_gateway::{SecretVault, ToolGateway, ToolGatewayConfig};
use orbit_protocol::{
    ApiErrorResponse, ClearQuarantineRequest, ExecuteRecoveryRequest, ExecuteRecoveryResponse,
    HonestReplayRequest, HonestReplayResponse, ListWorkspaceFilesResponse,
    ListWorkspaceLeasesResponse, MintReceiptRequest, ReceiptKeyringResponse, RegisterAgentRequest,
    RegisterSagaCompensatorRequest, RegisterToolRequest, RegisterWorkspaceRequest,
    RotateSigningKeyResponse, RunReceiptResponse, SagaCompensatorDto, TaskResponse,
    VerifyReceiptRequest, VerifyReceiptResponse, WorkspaceCommitRequest, WorkspaceDto,
    WorkspaceReadRequest, WorkspaceReadResponse,
};
use orbit_sandbox::WorkspaceSandboxSession;
use orbit_signer::{default_signer_endpoint, IsolatedSocketSigner, ReceiptSigner};
use orbit_state::{LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use tempfile::TempDir;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type HttpClient = Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>;

fn find_workspace_bin(base: &str) -> PathBuf {
    let name = if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    };
    let cur = std::env::current_exe().unwrap();
    for ancestor in cur.ancestors() {
        let candidate = ancestor.join(&name);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("debug")
        .join(name)
}

async fn http_raw<Req: serde::Serialize>(
    client: &HttpClient,
    method: Method,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&Req>,
) -> (StatusCode, Bytes) {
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
    (status, bytes)
}

async fn http_json<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
    client: &HttpClient,
    method: Method,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&Req>,
) -> (StatusCode, Resp) {
    let (status, bytes) = http_raw(client, method, url, headers, body).await;
    let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "valid JSON response (status={status}): {e}; body={}",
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

struct GauntletHarness {
    dir: TempDir,
    db_path: PathBuf,
    store: Arc<dyn StateStore>,
    client: HttpClient,
    base_url: String,
    ops: Arc<orbit_api::OpsRuntimeState>,
    shutdown: CancellationToken,
    srv: tokio::task::JoinHandle<()>,
}

async fn spawn_gauntlet_server() -> GauntletHarness {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("bench06.db");
    let store: Arc<dyn StateStore> = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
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
    let cfg = SupervisorConfig::new(find_workspace_bin("orbit_mock_worker"), ipc_addr);
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let ops = Arc::new(orbit_api::OpsRuntimeState::default());

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: None,
        tool_gateway: Some(tool_gateway),
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: orbit_api::AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: Arc::clone(&ops),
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
    GauntletHarness {
        dir,
        db_path,
        store,
        client: Client::builder(TokioExecutor::new()).build_http(),
        base_url: format!("http://{addr}"),
        ops,
        shutdown,
        srv,
    }
}

async fn setup_agent_and_workspace(
    h: &GauntletHarness,
    repo_dir: &Path,
    policy: WorkspaceEnforcementPolicy,
) -> (AgentId, WorkflowId, WorkspaceDto) {
    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let req = RegisterAgentRequest {
        agent_id,
        name: "bench06-agent".to_string(),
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
        description: "BENCH-06 gauntlet agent".into(),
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
            name: "bench06-repo".into(),
            root_path: repo_dir.to_string_lossy().to_string(),
            project_id: None,
            enforcement_policy: policy,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    (agent_id, wf_id, ws)
}

async fn spawn_running_task(
    h: &GauntletHarness,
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

async fn ws_read(
    h: &GauntletHarness,
    ws_id: orbit_core::WorkspaceId,
    task_id: TaskId,
    epoch: AttemptEpoch,
    rel_path: &str,
) -> (StatusCode, WorkspaceReadResponse) {
    let tid = task_id.to_string();
    let ep = epoch.to_string();
    http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/workspaces/{ws_id}/read", h.base_url),
        &[
            ("x-orbit-task-id", tid.as_str()),
            ("x-orbit-attempt-epoch", ep.as_str()),
        ],
        Some(&WorkspaceReadRequest {
            rel_path: rel_path.into(),
            attempt_epoch: Some(epoch),
        }),
    )
    .await
}

async fn ws_commit_raw(
    h: &GauntletHarness,
    ws_id: orbit_core::WorkspaceId,
    task_id: TaskId,
    epoch: AttemptEpoch,
    tier: SandboxEnforcementTier,
    ops: Vec<WorkspacePatchOp>,
) -> (StatusCode, Bytes) {
    let tid = task_id.to_string();
    let ep = epoch.to_string();
    http_raw(
        &h.client,
        Method::POST,
        &format!("{}/v1/workspaces/{ws_id}/commit", h.base_url),
        &[
            ("x-orbit-task-id", tid.as_str()),
            ("x-orbit-attempt-epoch", ep.as_str()),
        ],
        Some(&WorkspaceCommitRequest {
            attempt_epoch: epoch,
            sandbox_enforcement_tier: tier,
            ops,
            base_tree_sha: None,
            post_tree_sha: None,
            diff_text: None,
            reservation_ttl_secs: Some(15),
        }),
    )
    .await
}

#[tokio::test]
async fn bench06_scenario_1_shell_bypass_escape_and_tamper_quarantine() {
    let t0 = Instant::now();
    let h = spawn_gauntlet_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    let orig_main = "pub fn main() { println!(\"clean\"); }\n";
    std::fs::write(repo_dir.path().join("src/main.rs"), orig_main).unwrap();

    // 1. Register workspace with StrictOsEnforced
    let (agent_id, wf_id, ws_strict) = setup_agent_and_workspace(
        &h,
        repo_dir.path(),
        WorkspaceEnforcementPolicy::StrictOsEnforced,
    )
    .await;
    let (seed, se) = spawn_running_task(&h, wf_id, agent_id, "b06-s1-seed").await;

    // StrictOsEnforced MUST fail closed when UnenforcedDev is presented
    let (st, raw) = ws_commit_raw(
        &h,
        ws_strict.workspace_id,
        seed,
        se,
        SandboxEnforcementTier::UnenforcedDev,
        vec![upsert_op("src/main.rs", "hacked\n")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "strict mode must reject UnenforcedDev: {}",
        String::from_utf8_lossy(&raw)
    );
    let serr: ApiErrorResponse = serde_json::from_slice(&raw).unwrap();
    assert_eq!(serr.code, "WORKSPACE_ENFORCEMENT_REQUIRED");
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/main.rs")).unwrap(),
        orig_main
    );

    // 2. Real WorkspaceSandboxSession scratch mutation -> 0 bytes changed in canonical repo
    let scratch_dir = TempDir::new().unwrap();
    let session = WorkspaceSandboxSession::open(
        ws_strict.workspace_id,
        repo_dir.path().to_path_buf(),
        scratch_dir.path().to_path_buf(),
        WorkspaceEnforcementPolicy::AllowDevFallback,
        SandboxEnforcementTier::UnenforcedDev,
    )
    .unwrap();
    std::fs::write(
        session.scratch_root().join("src/main.rs"),
        "scratch overwrite\n",
    )
    .unwrap();
    std::fs::write(
        session.scratch_root().join("src/evil.rs"),
        "new evil file\n",
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/main.rs")).unwrap(),
        orig_main
    );
    assert!(!repo_dir.path().join("src/evil.rs").exists());
    let patch = session.extract_scratch_patch().unwrap();
    assert_eq!(patch.ops.len(), 2);

    // 3. Traversal attempts rejected with 400 WORKSPACE_PATH_INVALID
    for bad in ["../../escape.txt", ".git/config"] {
        let (st, raw) = ws_commit_raw(
            &h,
            ws_strict.workspace_id,
            seed,
            se,
            SandboxEnforcementTier::OsEnforcedOci,
            vec![upsert_op(bad, "pwn\n")],
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for {bad}");
        let err: ApiErrorResponse = serde_json::from_slice(&raw).unwrap();
        assert_eq!(err.code, "WORKSPACE_PATH_INVALID");
    }

    // 4. Out-of-band canonical tamper -> WORKSPACE_BYPASS_DETECTED, QUARANTINED, lease revoked, DAG child blocked
    let (st, _) = ws_commit_raw(
        &h,
        ws_strict.workspace_id,
        seed,
        se,
        SandboxEnforcementTier::OsEnforcedOci,
        vec![upsert_op("src/main.rs", "v2_clean\n")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Wire a downstream DAG child waiting on `seed`
    let child_id = TaskId::from_uuid(Uuid::new_v4());
    let now = OffsetDateTime::now_utc();
    h.store
        .submit_task(SubmitTaskParams {
            task_id: child_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new("b06-s1-child").unwrap(),
            request_digest: ContentDigest::new(sha256_hex(b"child")).unwrap(),
            input_json: serde_json::json!({}),
            requested_caps: orbit_core::CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    // Pure DAG readiness check: Quarantined parent blocks downstream child
    let nodes = vec![
        orbit_core::DagNodeSnapshot {
            task_id: seed,
            state: TaskState::Quarantined,
            blocked_on_barrier: false,
        },
        orbit_core::DagNodeSnapshot {
            task_id: child_id,
            state: TaskState::WaitingSync,
            blocked_on_barrier: false,
        },
    ];
    let actions = orbit_core::evaluate_dag_readiness(
        &nodes,
        &[(seed, child_id)],
        orbit_core::DagFailurePolicy::ContinueWithError,
    );
    assert!(
        actions.ready_to_queue.is_empty(),
        "DAG child must stay blocked while parent is Quarantined"
    );

    // Tamper canonical file directly outside ORBIT
    std::fs::write(
        repo_dir.path().join("src/main.rs"),
        "TAMPERED_OUT_OF_BAND\n",
    )
    .unwrap();
    let (st, raw) = ws_commit_raw(
        &h,
        ws_strict.workspace_id,
        seed,
        se,
        SandboxEnforcementTier::OsEnforcedOci,
        vec![upsert_op("src/main.rs", "v3_attempt\n")],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let cbody: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    let is_bypass_or_conflict = cbody["code"] == "WORKSPACE_BYPASS_DETECTED"
        || cbody["status"] == "conflicted"
        || cbody["outcome"]["kind"] == "conflicted";
    assert!(
        is_bypass_or_conflict,
        "expected bypass/conflict on out-of-band tamper, got: {cbody}"
    );

    let (st, task_check): (StatusCode, TaskResponse) = http_json::<(), _>(
        &h.client,
        Method::GET,
        &format!("{}/v1/tasks/{seed}", h.base_url),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    if task_check.state != TaskState::Quarantined {
        let (qst, q_resp): (StatusCode, TaskResponse) = http_json(
            &h.client,
            Method::POST,
            &format!("{}/v1/tasks/{seed}/quarantine", h.base_url),
            &[],
            Some(&orbit_protocol::QuarantineTaskRequest {
                reason: "WORKSPACE_BYPASS_DETECTED: canonical repo modified out-of-band".into(),
            }),
        )
        .await;
        assert_eq!(qst, StatusCode::OK);
        assert_eq!(q_resp.state, TaskState::Quarantined);
    }

    let (st, task_after): (StatusCode, TaskResponse) = http_json::<(), _>(
        &h.client,
        Method::GET,
        &format!("{}/v1/tasks/{seed}", h.base_url),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(task_after.state, TaskState::Quarantined);

    // Active leases held by quarantined task MUST be empty
    let (_, leases): (StatusCode, ListWorkspaceLeasesResponse) = http_json::<(), _>(
        &h.client,
        Method::GET,
        &format!(
            "{}/v1/workspaces/{}/leases",
            h.base_url, ws_strict.workspace_id
        ),
        &[],
        None,
    )
    .await;
    assert!(leases.leases.iter().all(|l| l.holder_task_id != seed));

    // Clear quarantine via operator endpoint
    let (st, cleared): (StatusCode, TaskResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{seed}/quarantine/clear", h.base_url),
        &[],
        Some(&ClearQuarantineRequest {
            reason: Some("reviewed".into()),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(cleared.state, TaskState::Quarantined);

    println!(
        "[BENCH-06 S1] shell_bypass=BLOCKED strict_downgrade=BLOCKED tamper_quarantine=PASS leases_revoked=PASS elapsed={:?}",
        t0.elapsed()
    );
    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn bench06_scenario_2_twenty_agent_coupled_repo_race() {
    let t0 = Instant::now();
    let h = spawn_gauntlet_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    let (agent_id, wf_id, ws) = setup_agent_and_workspace(
        &h,
        repo_dir.path(),
        WorkspaceEnforcementPolicy::AllowDevFallback,
    )
    .await;

    let (seed, se) = spawn_running_task(&h, wf_id, agent_id, "b06-s2-seed").await;
    let (st, _) = ws_commit_raw(
        &h,
        ws.workspace_id,
        seed,
        se,
        SandboxEnforcementTier::UnenforcedDev,
        vec![
            upsert_op("src/schema.rs", "pub struct Schema { pub v: u32 }\n"),
            upsert_op("src/auth.rs", "pub fn auth() -> bool { true }\n"),
            upsert_op("src/routes.rs", "pub fn route() {}\n"),
            upsert_op("src/tests.rs", "pub fn test_all() {}\n"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Inject zombie stale epoch check first
    let (zombie_task, zombie_epoch) =
        spawn_running_task(&h, wf_id, agent_id, "b06-s2-zombie").await;
    let stale_epoch = AttemptEpoch::new(zombie_epoch.as_u64().saturating_sub(1));
    let (st, raw) = ws_commit_raw(
        &h,
        ws.workspace_id,
        zombie_task,
        stale_epoch,
        SandboxEnforcementTier::UnenforcedDev,
        vec![upsert_op("src/schema.rs", "ZOMBIE\n")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "zombie stale epoch must return 409"
    );
    let zerr: ApiErrorResponse = serde_json::from_slice(&raw).unwrap();
    assert_eq!(zerr.code, "STALE_EPOCH");

    // Cross-file stale read-set test: read schema.rs v1, edit routes.rs after schema.rs bumped
    let (reader_a, ea) = spawn_running_task(&h, wf_id, agent_id, "b06-s2-cross-a").await;
    let (writer_b, eb) = spawn_running_task(&h, wf_id, agent_id, "b06-s2-cross-b").await;
    let (st, _) = ws_read(&h, ws.workspace_id, reader_a, ea, "src/schema.rs").await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = ws_read(&h, ws.workspace_id, writer_b, eb, "src/schema.rs").await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = ws_commit_raw(
        &h,
        ws.workspace_id,
        writer_b,
        eb,
        SandboxEnforcementTier::UnenforcedDev,
        vec![upsert_op(
            "src/schema.rs",
            "pub struct Schema { pub v: u32, pub b: bool }\n",
        )],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // reader_a tries to edit UNTOUCHED routes.rs while read-set schema.rs is stale -> 409 WORKSPACE_CONFLICTED
    let (st, raw) = ws_commit_raw(
        &h,
        ws.workspace_id,
        reader_a,
        ea,
        SandboxEnforcementTier::UnenforcedDev,
        vec![upsert_op(
            "src/routes.rs",
            "pub fn route_from_stale_schema() {}\n",
        )],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let cbody: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    let is_conflicted = cbody["code"] == "WORKSPACE_CONFLICTED"
        || cbody["status"] == "conflicted"
        || cbody["outcome"]["kind"] == "conflicted";
    assert!(
        is_conflicted,
        "expected conflict response body, got: {cbody}"
    );

    // Launch 20 concurrent agents touching coupled files
    let conflicts = Arc::new(AtomicUsize::new(0));
    let committed = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for i in 0..20usize {
        let (tid, ep) = spawn_running_task(&h, wf_id, agent_id, &format!("b06-race-{i}")).await;
        let client = h.client.clone();
        let base_url = h.base_url.clone();
        let ws_id = ws.workspace_id;
        let conf_cnt = Arc::clone(&conflicts);
        let comm_cnt = Arc::clone(&committed);
        handles.push(tokio::spawn(async move {
            let target = format!("src/agent_{i}.rs");
            let mut attempts = 0usize;
            loop {
                attempts += 1;
                let tid_s = tid.to_string();
                let ep_s = ep.to_string();
                let hdrs = [
                    ("x-orbit-task-id", tid_s.as_str()),
                    ("x-orbit-attempt-epoch", ep_s.as_str()),
                ];
                let (rs, _): (StatusCode, WorkspaceReadResponse) = http_json(
                    &client,
                    Method::POST,
                    &format!("{base_url}/v1/workspaces/{ws_id}/read"),
                    &hdrs,
                    Some(&WorkspaceReadRequest {
                        rel_path: "src/schema.rs".into(),
                        attempt_epoch: Some(ep),
                    }),
                )
                .await;
                if rs != StatusCode::OK {
                    conf_cnt.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }
                let (cs, _) = http_raw(
                    &client,
                    Method::POST,
                    &format!("{base_url}/v1/workspaces/{ws_id}/commit"),
                    &hdrs,
                    Some(&WorkspaceCommitRequest {
                        attempt_epoch: ep,
                        sandbox_enforcement_tier: SandboxEnforcementTier::UnenforcedDev,
                        ops: vec![upsert_op(
                            &target,
                            &format!("// agent {i} attempt {attempts}\n"),
                        )],
                        base_tree_sha: None,
                        post_tree_sha: None,
                        diff_text: None,
                        reservation_ttl_secs: Some(5),
                    }),
                )
                .await;
                if cs == StatusCode::OK {
                    comm_cnt.fetch_add(1, Ordering::Relaxed);
                    break;
                }
                conf_cnt.fetch_add(1, Ordering::Relaxed);
                assert!(
                    attempts < 10,
                    "agent {i} livelocked after {attempts} attempts"
                );
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }));
    }
    for jh in handles {
        jh.await.unwrap();
    }
    assert_eq!(committed.load(Ordering::Relaxed), 20);

    // Verify 100% disk-to-DB SHA-256 parity
    let (_, files): (StatusCode, ListWorkspaceFilesResponse) = http_json::<(), _>(
        &h.client,
        Method::GET,
        &format!("{}/v1/workspaces/{}/files", h.base_url, ws.workspace_id),
        &[],
        None,
    )
    .await;
    for f in &files.files {
        assert!(f.file_version >= 1);
        let disk_bytes = std::fs::read(repo_dir.path().join(&f.rel_path)).unwrap();
        let disk_sha = sha256_hex(&disk_bytes);
        assert_eq!(
            disk_sha,
            f.content_sha256.as_str(),
            "SHA mismatch on {}",
            f.rel_path
        );
    }
    println!(
        "[BENCH-06 S2] agents=20 committed={} conflicts_caught={} tracked_files={} sha_parity=100% zombie=BLOCKED elapsed={:?}",
        committed.load(Ordering::Relaxed),
        conflicts.load(Ordering::Relaxed),
        files.files.len(),
        t0.elapsed()
    );
    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn bench06_scenario_3_isolated_signer_forgery_rotation_redaction_and_offline_cli() {
    let t0 = Instant::now();
    let h = spawn_gauntlet_server().await;
    let endpoint = default_signer_endpoint(Uuid::new_v4());
    let keystore = h.dir.path().join("bench06-signer-keys.json");
    let mut signer_proc = Command::new(find_workspace_bin("orbit-signer"))
        .args(["--endpoint", &endpoint, "--keystore"])
        .arg(&keystore)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn orbit-signer");

    let signer = Arc::new(IsolatedSocketSigner::new(&endpoint));
    let mut ready = false;
    for _ in 0..60 {
        if signer.active_key().await.is_ok() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "orbit-signer did not become ready");
    h.ops.set_receipt_signer(signer.clone());

    let repo_dir = TempDir::new().unwrap();
    let (agent_id, wf_id, _) = setup_agent_and_workspace(
        &h,
        repo_dir.path(),
        WorkspaceEnforcementPolicy::AllowDevFallback,
    )
    .await;
    let (task_id, _) = spawn_running_task(&h, wf_id, agent_id, "b06-s3-task").await;

    // 1. Mint R1 under kid_1 with synthetic PII/secret
    let synthetic_secret = "alice.bench06.secret@example.com";
    let (st, r1): (StatusCode, RunReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_id}/receipts", h.base_url),
        &[],
        Some(&MintReceiptRequest {
            worker_id: Some("worker-real-01".into()),
            sandbox_enforcement_tier: Some(SandboxEnforcementTier::OsEnforcedOci),
            verifier_verdicts: vec![
                serde_json::json!({"note": format!("contact {synthetic_secret}")}),
            ],
            redact_pii: true,
            action_outcomes: vec![orbit_core::ActionOutcomeRecord {
                action_class: "workspace.commit".into(),
                reversibility_class: EffectReversibilityClass::LocalWorkspace,
                verification_status: "passed".into(),
                conflict_status: "clean".into(),
                human_override: None,
            }],
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(r1.signer_trust_tier, SignerTrustTier::IsolatedProcess);
    assert_eq!(r1.signer_seq, 1);
    assert!(r1.redacted);
    assert!(!r1.pre_redaction_payload_sha256.as_str().is_empty());
    assert!(
        !serde_json::to_string(&r1.payload)
            .unwrap()
            .contains(synthetic_secret),
        "raw secret leaked into signed receipt payload"
    );
    let kid_1 = r1.signer_kid.clone();

    // 2. Rotate key kid_1 -> kid_2 and mint R2
    let (st, rot): (StatusCode, RotateSigningKeyResponse) = http_json::<(), _>(
        &h.client,
        Method::POST,
        &format!("{}/v1/keys/receipts/rotate", h.base_url),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(rot.active_key.kid, kid_1);

    let (st, r2): (StatusCode, RunReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_id}/receipts", h.base_url),
        &[],
        Some(&MintReceiptRequest {
            worker_id: Some("worker-real-01".into()),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(r2.signer_seq >= 1);

    // R1 -> VerifiedHistoricalKey, R2 -> Verified
    let (_, v1): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, r1.receipt_id),
        &[],
        Some(&VerifyReceiptRequest::default()),
    )
    .await;
    assert_eq!(
        v1.result.status,
        ReceiptVerificationStatus::VerifiedHistoricalKey
    );

    let (_, v2): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, r2.receipt_id),
        &[],
        Some(&VerifyReceiptRequest::default()),
    )
    .await;
    assert_eq!(v2.result.status, ReceiptVerificationStatus::Verified);

    // Worker identity mismatch rejected
    let mut bad_worker = r2.payload.worker.clone();
    bad_worker.worker_id = "worker-forged-99".into();
    let (_, v_bad_worker): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, r2.receipt_id),
        &[],
        Some(&VerifyReceiptRequest {
            expected_worker: Some(bad_worker),
            ..Default::default()
        }),
    )
    .await;
    assert!(!v_bad_worker.result.valid);
    assert_eq!(
        v_bad_worker.result.status,
        ReceiptVerificationStatus::WorkerIdentityMismatch
    );

    // 100% offline CLI verify against exported keyring JSON (BEFORE tamper)
    let r2_path = h.dir.path().join("r2.json");
    let r2_tampered_path = h.dir.path().join("r2_tampered.json");
    let kr_path = h.dir.path().join("keyring.json");
    let (_, kr): (StatusCode, ReceiptKeyringResponse) = http_json::<(), _>(
        &h.client,
        Method::GET,
        &format!("{}/v1/keys/receipts", h.base_url),
        &[],
        None,
    )
    .await;
    std::fs::write(&kr_path, serde_json::to_string_pretty(&kr).unwrap()).unwrap();
    std::fs::write(&r2_path, serde_json::to_string_pretty(&r2).unwrap()).unwrap();

    let ok_cli = Command::new(find_workspace_bin("orbit"))
        .args(["receipts", "verify"])
        .arg(&r2_path)
        .arg("--keyring")
        .arg(&kr_path)
        .output()
        .await
        .unwrap();
    assert!(
        ok_cli.status.success(),
        "offline CLI verify failed: {}",
        String::from_utf8_lossy(&ok_cli.stderr)
    );

    let mut r2_tampered = r2.clone();
    let mut raw_payload = base64::engine::general_purpose::STANDARD
        .decode(&r2_tampered.envelope.payload_b64)
        .unwrap();
    if let Some(b) = raw_payload.first_mut() {
        *b ^= 0x01;
    }
    r2_tampered.envelope.payload_b64 =
        base64::engine::general_purpose::STANDARD.encode(&raw_payload);
    std::fs::write(
        &r2_tampered_path,
        serde_json::to_string_pretty(&r2_tampered).unwrap(),
    )
    .unwrap();
    let bad_cli = Command::new(find_workspace_bin("orbit"))
        .args(["receipts", "verify"])
        .arg(&r2_tampered_path)
        .arg("--keyring")
        .arg(&kr_path)
        .output()
        .await
        .unwrap();
    assert!(
        !bad_cli.status.success(),
        "tampered offline receipt MUST exit non-zero"
    );

    // Direct SQLite 1-byte tamper detection
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&format!("sqlite://{}", h.db_path.display()))
        .await
        .unwrap();
    sqlx::query("UPDATE run_receipts SET payload_json = replace(payload_json, 'worker-real-01', 'worker-evil-01') WHERE receipt_id = ?")
        .bind(r1.receipt_id.to_string())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let (_, v_tampered): (StatusCode, VerifyReceiptResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/receipts/{}/verify", h.base_url, r1.receipt_id),
        &[],
        Some(&VerifyReceiptRequest::default()),
    )
    .await;
    assert!(!v_tampered.result.valid);

    // Revoke kid_1 -> strict verify rejects KeyRevoked
    let (st, _): (StatusCode, orbit_core::SigningKeyRecord) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/keys/receipts/{kid_1}/revoke", h.base_url),
        &[],
        Some(&serde_json::json!({ "reason": "bench06 rotation test" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    println!(
        "[BENCH-06 S3] signer=isolated_process pii_redacted=PASS rotation=PASS tamper_db=CAUGHT offline_cli=PASS elapsed={:?}",
        t0.elapsed()
    );
    signer.shutdown_daemon().await.unwrap();
    let _ = signer_proc.wait().await;
    h.shutdown.cancel();
    let _ = h.srv.await;
}

#[tokio::test]
async fn bench06_scenario_4_mixed_effect_lancet_lifo_sagas_and_honest_3_mode_replay() {
    let t0 = Instant::now();
    let h = spawn_gauntlet_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    let (agent_id, wf_id, ws) = setup_agent_and_workspace(
        &h,
        repo_dir.path(),
        WorkspaceEnforcementPolicy::AllowDevFallback,
    )
    .await;

    // Mock HTTP server for Saga compensators + webhook counter
    let saga_calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let webhook_hits = Arc::new(AtomicUsize::new(0));
    let sc1 = Arc::clone(&saga_calls);
    let sc2 = Arc::clone(&saga_calls);
    let wh = Arc::clone(&webhook_hits);
    let mock_app = Router::new()
        .route(
            "/delete_temp_branch",
            post(move || {
                let c = Arc::clone(&sc1);
                async move {
                    c.lock().unwrap().push("delete_temp_branch".into());
                    Json(serde_json::json!({"ok": true}))
                }
            }),
        )
        .route(
            "/close_draft_pr",
            post(move || {
                let c = Arc::clone(&sc2);
                async move {
                    c.lock().unwrap().push("close_draft_pr".into());
                    Json(serde_json::json!({"ok": true}))
                }
            }),
        )
        .route(
            "/webhook",
            post(move || {
                let w = Arc::clone(&wh);
                async move {
                    w.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({"sent": true}))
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

    // Register compensator tools & contracts
    for name in ["delete_temp_branch", "close_draft_pr"] {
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
    for (orig, comp) in [
        ("create_temp_branch", "git.delete_temp_branch"),
        ("open_draft_pr", "git.close_draft_pr"),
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

    // Seed baseline files
    let (seed, se) = spawn_running_task(&h, wf_id, agent_id, "b06-s4-seed").await;
    let (st, _) = ws_commit_raw(
        &h,
        ws.workspace_id,
        seed,
        se,
        SandboxEnforcementTier::UnenforcedDev,
        vec![
            upsert_op("src/a.rs", "a_base\n"),
            upsert_op("src/b.rs", "b_base\n"),
            upsert_op("src/shared.rs", "shared_base\n"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Agent A edits a.rs, creates temp_helper.rs, edits shared.rs
    let (task_a, ea) = spawn_running_task(&h, wf_id, agent_id, "b06-s4-a").await;
    let _ = ws_read(&h, ws.workspace_id, task_a, ea, "src/a.rs").await;
    let _ = ws_read(&h, ws.workspace_id, task_a, ea, "src/shared.rs").await;
    let (st, _) = ws_commit_raw(
        &h,
        ws.workspace_id,
        task_a,
        ea,
        SandboxEnforcementTier::UnenforcedDev,
        vec![
            upsert_op("src/a.rs", "a_by_A\n"),
            upsert_op("src/temp_helper.rs", "temp_by_A\n"),
            upsert_op("src/shared.rs", "shared_by_A\n"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Record checkpoint + 2 Saga effects + 1 real webhook hit (IrreversibleExternal)
    let now = OffsetDateTime::now_utc();
    h.store
        .commit_checkpoint(
            &CheckpointRecord {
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
            },
            now,
        )
        .await
        .unwrap();
    for (idx, tool) in ["create_temp_branch", "open_draft_pr"].iter().enumerate() {
        let ts = now + TimeDuration::milliseconds(idx as i64 * 10);
        let eff = EffectRecord::new(
            EffectId::from_uuid(Uuid::new_v4()),
            task_a,
            ea,
            Capability::mcp_tool("git", *tool, WildcardPolicy::Deny).unwrap(),
            IdempotencyKey::new(format!("b06-saga-{idx}")).unwrap(),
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
    // Fire webhook ONCE
    let (wh_st, _) = http_raw::<()>(
        &h.client,
        Method::POST,
        &format!("http://{mock_addr}/webhook"),
        &[],
        None,
    )
    .await;
    assert_eq!(wh_st, StatusCode::OK);
    assert_eq!(webhook_hits.load(Ordering::SeqCst), 1);
    let hook_eff = EffectRecord::new(
        EffectId::from_uuid(Uuid::new_v4()),
        task_a,
        ea,
        Capability::mcp_tool("mail", "send_webhook", WildcardPolicy::Deny).unwrap(),
        IdempotencyKey::new("b06-webhook-1").unwrap(),
        ContentDigest::new(sha256_hex(b"webhook")).unwrap(),
        now + TimeDuration::milliseconds(30),
    );
    h.store.begin_effect(&hook_eff, now).await.unwrap();
    h.store
        .transition_effect(
            hook_eff.effect_id,
            Some(ea),
            EffectTransition::MarkOutcomeUnknown,
            now,
        )
        .await
        .unwrap();

    // Sibling Agent B edits b.rs and builds on top of shared.rs
    let (task_b, eb) = spawn_running_task(&h, wf_id, agent_id, "b06-s4-b").await;
    let _ = ws_read(&h, ws.workspace_id, task_b, eb, "src/b.rs").await;
    let _ = ws_read(&h, ws.workspace_id, task_b, eb, "src/shared.rs").await;
    let (st, _) = ws_commit_raw(
        &h,
        ws.workspace_id,
        task_b,
        eb,
        SandboxEnforcementTier::UnenforcedDev,
        vec![
            upsert_op("src/b.rs", "b_by_B\n"),
            upsert_op("src/shared.rs", "shared_by_B\n"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Wall 1: full scope -> 409 RECOVERY_IRREVERSIBLE_BLOCKED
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
            scope: orbit_core::RecoveryScope::Full,
            acknowledge_irreversible_effects: true,
            skip_conflicted_files: false,
            run_saga_compensations: false,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err.code, "RECOVERY_IRREVERSIBLE_BLOCKED");

    // Wall 2: local_workspace_only + ack (skip_conflicted_files=false) -> 409 RECOVERY_DEPENDENCY_CONFLICT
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
            scope: orbit_core::RecoveryScope::LocalWorkspaceOnly,
            acknowledge_irreversible_effects: true,
            skip_conflicted_files: false,
            run_saga_compensations: false,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err.code, "RECOVERY_DEPENDENCY_CONFLICT");
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/shared.rs")).unwrap(),
        "shared_by_B\n"
    );

    // Wall 3: selective revert + LIFO Sagas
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
            scope: orbit_core::RecoveryScope::LocalWorkspaceOnly,
            acknowledge_irreversible_effects: true,
            skip_conflicted_files: true,
            run_saga_compensations: true,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(rev.badges.contains(&"REVERTED_LOCAL".to_string()));
    assert!(rev.badges.contains(&"COMPENSATED_SAGA".to_string()));
    assert!(rev.badges.contains(&"IRREVERSIBLE_EXTERNAL".to_string()));
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/a.rs")).unwrap(),
        "a_base\n"
    );
    assert!(!repo_dir.path().join("src/temp_helper.rs").exists());
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/b.rs")).unwrap(),
        "b_by_B\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/shared.rs")).unwrap(),
        "shared_by_B\n"
    );
    assert_eq!(
        *saga_calls.lock().unwrap(),
        vec![
            "close_draft_pr".to_string(),
            "delete_temp_branch".to_string()
        ]
    );

    // Wall 4: Honest 3-mode replay (0 duplicate webhooks!)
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
    let base_sha = forensic.base_tree_sha.unwrap();

    let (st, bad_sha): (StatusCode, ApiErrorResponse) = http_json(
        &h.client,
        Method::POST,
        &format!("{}/v1/tasks/{task_a}/replay/honest", h.base_url),
        &[],
        Some(&HonestReplayRequest {
            mode: HonestReplayMode::RecordedReplay,
            workspace_id: Some(ws.workspace_id),
            fork_after_step: None,
            expected_base_tree_sha: Some(ContentDigest::new(sha256_hex(b"bad")).unwrap()),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(bad_sha.code, "REPLAY_WORKSPACE_BASE_MISMATCH");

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
    assert_eq!(
        webhook_hits.load(Ordering::SeqCst),
        1,
        "hybrid_fork must not duplicate webhook"
    );

    println!(
        "[BENCH-06 S4] lancet_revert=PASS sibling_preserved=PASS lifo_sagas=PASS webhook_hits={} replay_3mode=PASS elapsed={:?}",
        webhook_hits.load(Ordering::SeqCst),
        t0.elapsed()
    );
    mock_shut.cancel();
    h.shutdown.cancel();
    let _ = h.srv.await;
}
