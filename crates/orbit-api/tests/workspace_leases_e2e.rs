//! End-to-end verification suite for Feature 1 Phase F1.1:
//! - Test 1: STORM stale read-set catch (target untouched, read dependency bumped -> 409 WORKSPACE_CONFLICTED)
//! - Test 2: Zombie stale epoch fencing (`attempt_epoch` 1 vs 2 -> 409 STALE_EPOCH, 0 bytes written)
//! - Test 3: Shell bypass impossibility (`WorkspaceSandboxSession` scratch isolation + tamper -> QUARANTINED)
//! - Test 4: 20-agent parallel coding race (0 lost writes, 0 silent overwrites, monotonic versions)
//! - Test 5: Quarantine blocks downstream DAG child & revokes leases until `/quarantine/clear`

use std::collections::BTreeSet;
use std::sync::Arc;

use base64::Engine as _;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState};
use orbit_core::{
    sha256_hex, AgentId, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant, ContentDigest,
    CoreError, GrantId, IdempotencyKey, SandboxEnforcementTier, TaskId, TaskState,
    TaskTransitionTrigger, WildcardPolicy, WorkflowId, WorkspaceEnforcementPolicy,
    WorkspacePatchOp,
};
use orbit_protocol::{
    ApiErrorResponse, ClearQuarantineRequest, ListWorkspaceFilesResponse,
    ListWorkspaceLeasesResponse, QuarantineTaskRequest, RegisterAgentRequest,
    RegisterWorkspaceRequest, TaskResponse, WorkspaceCommitRequest, WorkspaceCommitResponse,
    WorkspaceDto, WorkspaceReadRequest, WorkspaceReadResponse,
};
use orbit_sandbox::WorkspaceSandboxSession;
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

async fn spawn_test_server() -> (
    TempDir,
    Arc<dyn StateStore>,
    HttpClient,
    String,
    CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(dir.path()));
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let cfg = SupervisorConfig::new(find_mock_worker_bin(), ipc_addr);
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: None,
        tool_gateway: None,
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
    let srv_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                srv_shut.cancelled().await;
            })
            .await
            .unwrap();
    });

    let client = Client::builder(TokioExecutor::new()).build_http();
    let base_url = format!("http://{addr}");
    (dir, store, client, base_url, shutdown, srv_task)
}

async fn register_fs_agent(client: &HttpClient, base_url: &str, name: &str) -> AgentId {
    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let req = RegisterAgentRequest {
        agent_id,
        name: name.to_string(),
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
        ],
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        description: "F1 test agent".to_string(),
        skills: vec![],
        input_schema: None,
        output_schema: None,
    };
    let (status, body): (StatusCode, orbit_protocol::AgentResponse) = http_json(
        client,
        Method::POST,
        &format!("{base_url}/v1/agents"),
        &[],
        Some(&req),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    body.agent_id
}

async fn spawn_running_task(
    store: &Arc<dyn StateStore>,
    wf_id: WorkflowId,
    agent_id: AgentId,
    key: &str,
) -> (TaskId, AttemptEpoch) {
    let now = OffsetDateTime::now_utc();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let digest = ContentDigest::new(sha256_hex(key.as_bytes())).unwrap();
    let mut requested_caps = orbit_core::CapabilitySet::new();
    requested_caps
        .insert(CapabilityGrant::new(
            GrantId::from_uuid(Uuid::new_v4()),
            Capability::fs_read("/src/*", WildcardPolicy::Deny).unwrap(),
            now + TimeDuration::hours(1),
        ))
        .unwrap();
    requested_caps
        .insert(CapabilityGrant::new(
            GrantId::from_uuid(Uuid::new_v4()),
            Capability::fs_write("/src/*", WildcardPolicy::Deny).unwrap(),
            now + TimeDuration::hours(1),
        ))
        .unwrap();
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let _ = store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(key).unwrap(),
            request_digest: digest,
            input_json: serde_json::json!({}),
            requested_caps,
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(
            task_id,
            TaskTransitionTrigger::Admitted,
            None,
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    let dispatched = store
        .transition_task(
            task_id,
            TaskTransitionTrigger::Dispatched,
            None,
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    assert_eq!(dispatched.state, TaskState::Running);
    (task_id, dispatched.attempt_epoch)
}

async fn register_dev_workspace(
    client: &HttpClient,
    base_url: &str,
    repo_dir: &std::path::Path,
) -> WorkspaceDto {
    let req = RegisterWorkspaceRequest {
        name: "f1-test-repo".to_string(),
        root_path: repo_dir.to_string_lossy().to_string(),
        project_id: None,
        enforcement_policy: WorkspaceEnforcementPolicy::AllowDevFallback,
    };
    let (status, ws): (StatusCode, WorkspaceDto) = http_json(
        client,
        Method::POST,
        &format!("{base_url}/v1/workspaces"),
        &[],
        Some(&req),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    ws
}

#[tokio::test]
async fn test_1_storm_stale_read_set_catch() {
    let (_db_dir, store, client, base_url, shutdown, srv) = spawn_test_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    std::fs::write(repo_dir.path().join("src/schema.rs"), "pub struct V1;\n").unwrap();
    std::fs::write(
        repo_dir.path().join("src/handler.rs"),
        "pub fn handle() {}\n",
    )
    .unwrap();

    let ws = register_dev_workspace(&client, &base_url, repo_dir.path()).await;
    let agent_id = register_fs_agent(&client, &base_url, "coder-a").await;
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());

    let (task_a, epoch_a) = spawn_running_task(&store, wf_id, agent_id, "storm-a").await;
    let (task_b, epoch_b) = spawn_running_task(&store, wf_id, agent_id, "storm-b").await;
    let (task_c, epoch_c) = spawn_running_task(&store, wf_id, agent_id, "storm-c").await;

    let hdrs_a = [
        ("x-orbit-task-id", task_a.to_string()),
        ("x-orbit-attempt-epoch", epoch_a.to_string()),
    ];
    let hdrs_a_ref: Vec<(&str, &str)> = hdrs_a.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let hdrs_b = [
        ("x-orbit-task-id", task_b.to_string()),
        ("x-orbit-attempt-epoch", epoch_b.to_string()),
    ];
    let hdrs_b_ref: Vec<(&str, &str)> = hdrs_b.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let hdrs_c = [
        ("x-orbit-task-id", task_c.to_string()),
        ("x-orbit-attempt-epoch", epoch_c.to_string()),
    ];
    let hdrs_c_ref: Vec<(&str, &str)> = hdrs_c.iter().map(|(k, v)| (*k, v.as_str())).collect();

    // Seed v1 of src/schema.rs via Task C so both A & B observe v1
    let (st, _): (StatusCode, WorkspaceCommitResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base_url}/v1/workspaces/{}/commit", ws.workspace_id),
        &hdrs_c_ref,
        Some(&WorkspaceCommitRequest {
            attempt_epoch: epoch_c,
            sandbox_enforcement_tier: SandboxEnforcementTier::UnenforcedDev,
            ops: vec![upsert_op("src/schema.rs", "pub struct V1;\n")],
            base_tree_sha: None,
            post_tree_sha: None,
            diff_text: None,
            reservation_ttl_secs: Some(15),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Agent A reads src/schema.rs (v1) and plans an edit to untouched src/handler.rs
    let (st, read_a): (StatusCode, WorkspaceReadResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base_url}/v1/workspaces/{}/read", ws.workspace_id),
        &hdrs_a_ref,
        Some(&WorkspaceReadRequest {
            rel_path: "src/schema.rs".to_string(),
            attempt_epoch: Some(epoch_a),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(read_a.file_version, 1);

    // Agent B reads src/schema.rs (v1) and commits breaking v2
    let _ = http_json::<_, WorkspaceReadResponse>(
        &client,
        Method::POST,
        &format!("{base_url}/v1/workspaces/{}/read", ws.workspace_id),
        &hdrs_b_ref,
        Some(&WorkspaceReadRequest {
            rel_path: "src/schema.rs".to_string(),
            attempt_epoch: Some(epoch_b),
        }),
    )
    .await;
    let (st, commit_b): (StatusCode, WorkspaceCommitResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base_url}/v1/workspaces/{}/commit", ws.workspace_id),
        &hdrs_b_ref,
        Some(&WorkspaceCommitRequest {
            attempt_epoch: epoch_b,
            sandbox_enforcement_tier: SandboxEnforcementTier::UnenforcedDev,
            ops: vec![upsert_op(
                "src/schema.rs",
                "pub struct V2 { pub id: u64 }\n",
            )],
            base_tree_sha: None,
            post_tree_sha: None,
            diff_text: Some("--- a/src/schema.rs\n+++ b/src/schema.rs\n".to_string()),
            reservation_ttl_secs: Some(15),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(commit_b.status, "applied");
    assert_eq!(commit_b.updated_files[0].file_version, 2);

    // Agent A tries to commit src/handler.rs (untouched!) -> MUST get 409 conflicted due to stale schema.rs read!
    let (st, commit_a): (StatusCode, WorkspaceCommitResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base_url}/v1/workspaces/{}/commit", ws.workspace_id),
        &hdrs_a_ref,
        Some(&WorkspaceCommitRequest {
            attempt_epoch: epoch_a,
            sandbox_enforcement_tier: SandboxEnforcementTier::UnenforcedDev,
            ops: vec![upsert_op("src/handler.rs", "pub fn handle_v1() {}\n")],
            base_tree_sha: None,
            post_tree_sha: None,
            diff_text: None,
            reservation_ttl_secs: Some(15),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(commit_a.status, "conflicted");
    assert!(commit_a
        .conflicts
        .iter()
        .any(|c| c.rel_path == "src/schema.rs"
            && c.expected_version == 1
            && c.current_version == 2));
    assert!(!commit_a.granted_reservation_keys.is_empty());

    // Canonical src/handler.rs was NOT silently overwritten
    let disk_handler = std::fs::read_to_string(repo_dir.path().join("src/handler.rs")).unwrap();
    assert_eq!(disk_handler, "pub fn handle() {}\n");

    // Task A transitioned to Conflicted
    let stored_a = store.get_task(task_a).await.unwrap().unwrap();
    assert_eq!(stored_a.record.state, TaskState::Conflicted);

    // Reservation lease visible via GET /v1/workspaces/{id}/leases
    let (st, leases): (StatusCode, ListWorkspaceLeasesResponse) = http_json::<(), _>(
        &client,
        Method::GET,
        &format!("{base_url}/v1/workspaces/{}/leases", ws.workspace_id),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(leases
        .leases
        .iter()
        .any(|l| l.resource_key == format!("workspace:{}:src/handler.rs", ws.workspace_id)));

    shutdown.cancel();
    let _ = srv.await;
}

#[tokio::test]
async fn test_2_zombie_stale_epoch_fencing() {
    let (_db_dir, store, client, base_url, shutdown, srv) = spawn_test_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    let ws = register_dev_workspace(&client, &base_url, repo_dir.path()).await;
    let agent_id = register_fs_agent(&client, &base_url, "zombie-coder").await;
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());

    let (task_id, epoch_1) = spawn_running_task(&store, wf_id, agent_id, "zombie-task").await;
    assert_eq!(epoch_1, AttemptEpoch::new(1));

    // Recover and re-dispatch -> epoch advances 1 -> 2
    let now = OffsetDateTime::now_utc();
    store
        .transition_task(
            task_id,
            TaskTransitionTrigger::RecoveryTriggered {
                reason: "stall".into(),
            },
            None,
            now,
        )
        .await
        .unwrap();
    store
        .transition_task(
            task_id,
            TaskTransitionTrigger::RecoveryReadyToRequeue,
            None,
            now,
        )
        .await
        .unwrap();
    let t2 = store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    assert_eq!(t2.attempt_epoch, AttemptEpoch::new(2));

    // Zombie worker presenting stale epoch 1 tries to commit
    let (st, err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base_url}/v1/workspaces/{}/commit", ws.workspace_id),
        &[
            ("x-orbit-task-id", &task_id.to_string()),
            ("x-orbit-attempt-epoch", "1"),
        ],
        Some(&WorkspaceCommitRequest {
            attempt_epoch: AttemptEpoch::new(1),
            sandbox_enforcement_tier: SandboxEnforcementTier::UnenforcedDev,
            ops: vec![upsert_op("src/zombie.rs", "bad write")],
            base_tree_sha: None,
            post_tree_sha: None,
            diff_text: None,
            reservation_ttl_secs: None,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err.code, "STALE_EPOCH");
    assert!(!repo_dir.path().join("src/zombie.rs").exists());

    shutdown.cancel();
    let _ = srv.await;
}

#[tokio::test]
async fn test_3_shell_bypass_impossibility_and_quarantine_on_tamper() {
    let (_db_dir, store, client, base_url, shutdown, srv) = spawn_test_server().await;
    let repo_dir = TempDir::new().unwrap();
    let scratch_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    std::fs::write(repo_dir.path().join("src/lib.rs"), "pub fn safe() {}\n").unwrap();

    let ws = register_dev_workspace(&client, &base_url, repo_dir.path()).await;
    let agent_id = register_fs_agent(&client, &base_url, "sandbox-coder").await;
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let (task_id, epoch) = spawn_running_task(&store, wf_id, agent_id, "sbx-task").await;

    // Open sandboxed workspace session (canonical snapshot mirrored into scratch)
    let session = WorkspaceSandboxSession::open(
        ws.workspace_id,
        repo_dir.path().to_path_buf(),
        scratch_dir.path().to_path_buf(),
        WorkspaceEnforcementPolicy::AllowDevFallback,
        SandboxEnforcementTier::UnenforcedDev,
    )
    .unwrap();

    // Mutate inside scratch via a real file write simulating shell sed/python mutation
    std::fs::write(
        session.scratch_root().join("src/lib.rs"),
        "pub fn updated() {}\n",
    )
    .unwrap();

    // Canonical repo on disk is 100% untouched
    session.verify_canonical_intact().unwrap();
    assert_eq!(
        std::fs::read_to_string(repo_dir.path().join("src/lib.rs")).unwrap(),
        "pub fn safe() {}\n"
    );

    // Out-of-band tamper on canonical directory is caught as WORKSPACE_BYPASS_DETECTED
    std::fs::write(repo_dir.path().join("src/tamper.rs"), "oops").unwrap();
    let bypass_err = session.verify_canonical_intact().unwrap_err();
    assert!(matches!(
        bypass_err.into_core(),
        CoreError::WorkspaceBypassDetected { .. }
    ));

    // Quarantine the task -> transitions to Quarantined and revokes workspace leases
    let (st, q_resp): (StatusCode, TaskResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base_url}/v1/tasks/{task_id}/quarantine"),
        &[],
        Some(&QuarantineTaskRequest {
            reason: "WORKSPACE_BYPASS_DETECTED: canonical repo modified out-of-band".to_string(),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(q_resp.state, TaskState::Quarantined);

    // Quarantined task cannot commit
    let (st, err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base_url}/v1/workspaces/{}/commit", ws.workspace_id),
        &[
            ("x-orbit-task-id", &task_id.to_string()),
            ("x-orbit-attempt-epoch", &epoch.to_string()),
        ],
        Some(&WorkspaceCommitRequest {
            attempt_epoch: epoch,
            sandbox_enforcement_tier: SandboxEnforcementTier::UnenforcedDev,
            ops: vec![upsert_op("src/new.rs", "blocked")],
            base_tree_sha: None,
            post_tree_sha: None,
            diff_text: None,
            reservation_ttl_secs: None,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(err.code, "TASK_QUARANTINED");

    shutdown.cancel();
    let _ = srv.await;
}

#[tokio::test]
async fn test_4_20_agent_parallel_coding_race() {
    let (_db_dir, store, client, base_url, shutdown, srv) = spawn_test_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    std::fs::write(repo_dir.path().join("src/shared.rs"), "v0\n").unwrap();

    let ws = register_dev_workspace(&client, &base_url, repo_dir.path()).await;
    let agent_id = register_fs_agent(&client, &base_url, "swarm-coder").await;
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());

    // Spawn 20 distinct running tasks that all read src/shared.rs (v0) and race to commit it
    let mut handles = Vec::new();
    for i in 0..20usize {
        let (task_id, epoch) =
            spawn_running_task(&store, wf_id, agent_id, &format!("race-{i}")).await;
        let client_c = client.clone();
        let base_c = base_url.clone();
        let ws_id = ws.workspace_id;
        handles.push(tokio::spawn(async move {
            let hdrs = [
                ("x-orbit-task-id", task_id.to_string()),
                ("x-orbit-attempt-epoch", epoch.to_string()),
            ];
            let hdrs_ref: Vec<(&str, &str)> = hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let (rst, _): (StatusCode, WorkspaceReadResponse) = http_json(
                &client_c,
                Method::POST,
                &format!("{base_c}/v1/workspaces/{ws_id}/read"),
                &hdrs_ref,
                Some(&WorkspaceReadRequest {
                    rel_path: "src/shared.rs".to_string(),
                    attempt_epoch: Some(epoch),
                }),
            )
            .await;
            assert_eq!(rst, StatusCode::OK);
            let (cst, body): (StatusCode, WorkspaceCommitResponse) = http_json(
                &client_c,
                Method::POST,
                &format!("{base_c}/v1/workspaces/{ws_id}/commit"),
                &hdrs_ref,
                Some(&WorkspaceCommitRequest {
                    attempt_epoch: epoch,
                    sandbox_enforcement_tier: SandboxEnforcementTier::UnenforcedDev,
                    ops: vec![upsert_op("src/shared.rs", &format!("agent-{i}\n"))],
                    base_tree_sha: None,
                    post_tree_sha: None,
                    diff_text: None,
                    reservation_ttl_secs: Some(15),
                }),
            )
            .await;
            (cst, body)
        }));
    }

    let mut applied = 0usize;
    let mut conflicted = 0usize;
    let mut winning_versions = BTreeSet::new();
    for h in handles {
        let (st, resp) = h.await.unwrap();
        match st {
            StatusCode::OK => {
                applied += 1;
                winning_versions.insert(resp.updated_files[0].file_version);
            }
            StatusCode::CONFLICT => {
                conflicted += 1;
                assert_eq!(resp.status, "conflicted");
            }
            other => panic!("unexpected status {other} in parallel race"),
        }
    }

    assert_eq!(applied + conflicted, 20);
    assert!(applied >= 1, "at least one winner must commit");
    // Monotonic versions strictly match applied count (zero lost writes, zero silent overwrites)
    let (st, files): (StatusCode, ListWorkspaceFilesResponse) = http_json::<(), _>(
        &client,
        Method::GET,
        &format!("{base_url}/v1/workspaces/{}/files", ws.workspace_id),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let shared = files
        .files
        .iter()
        .find(|f| f.rel_path == "src/shared.rs")
        .unwrap();
    assert_eq!(shared.file_version, applied as u64);
    assert_eq!(winning_versions.len(), applied);

    shutdown.cancel();
    let _ = srv.await;
}

#[tokio::test]
async fn test_5_quarantine_blocks_downstream_dag_and_operator_clear_works() {
    let (_db_dir, store, client, base_url, shutdown, srv) = spawn_test_server().await;
    let repo_dir = TempDir::new().unwrap();
    std::fs::create_dir_all(repo_dir.path().join("src")).unwrap();
    let ws = register_dev_workspace(&client, &base_url, repo_dir.path()).await;
    let agent_id = register_fs_agent(&client, &base_url, "dag-coder").await;
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());

    let (parent_id, parent_epoch) = spawn_running_task(&store, wf_id, agent_id, "dag-parent").await;

    // Acquire a workspace lease held by parent
    let _lease = store
        .acquire_lease(orbit_state::AcquireLeaseParams {
            resource_key: format!("workspace:{}:src/mod.rs", ws.workspace_id),
            task_id: parent_id,
            attempt_epoch: parent_epoch,
            ttl_seconds: 60,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .unwrap();

    // Create downstream DAG child blocked on parent
    let child_id = TaskId::from_uuid(Uuid::new_v4());
    let now = OffsetDateTime::now_utc();
    let mut child_rec = orbit_core::TaskRecord::new(child_id, wf_id, agent_id, now);
    child_rec
        .transition(TaskTransitionTrigger::Admitted, now)
        .unwrap();
    child_rec
        .transition(TaskTransitionTrigger::Dispatched, now)
        .unwrap();
    child_rec
        .transition(
            TaskTransitionTrigger::BlockedOnSync {
                reason: "waiting on parent".into(),
            },
            now,
        )
        .unwrap();
    assert_eq!(child_rec.state, TaskState::WaitingSync);

    // Pure DAG readiness check: Quarantined parent is NOT terminal and NOT Completed -> child MUST stay blocked!
    let nodes = vec![
        orbit_core::DagNodeSnapshot {
            task_id: parent_id,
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
        &[(parent_id, child_id)],
        orbit_core::DagFailurePolicy::ContinueWithError,
    );
    assert!(actions.ready_to_queue.is_empty());

    // Quarantine parent via HTTP API
    let (st, q_resp): (StatusCode, TaskResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base_url}/v1/tasks/{parent_id}/quarantine"),
        &[],
        Some(&QuarantineTaskRequest {
            reason: "policy violation".to_string(),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(q_resp.state, TaskState::Quarantined);

    // Lease MUST be revoked immediately
    let (st, leases): (StatusCode, ListWorkspaceLeasesResponse) = http_json::<(), _>(
        &client,
        Method::GET,
        &format!("{base_url}/v1/workspaces/{}/leases", ws.workspace_id),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(leases.leases.is_empty());

    // Operator clears quarantine -> task returns to Queued
    let (st, cleared): (StatusCode, TaskResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base_url}/v1/tasks/{parent_id}/quarantine/clear"),
        &[],
        Some(&ClearQuarantineRequest {
            reason: Some("operator reviewed and cleared".to_string()),
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cleared.state, TaskState::Queued);

    shutdown.cancel();
    let _ = srv.await;
}
