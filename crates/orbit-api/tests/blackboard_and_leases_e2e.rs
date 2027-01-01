//! E2E verification for Phase 3 Step 3.3:
//! - BENCH-03: 50-agent concurrent CAS state race (`0` silent clobbers, `state_conflicts` & events)
//! - All 5 ConflictPolicies (`RejectStale`, `ExclusiveLock`, `StructuredMerge`, `SerializeQueue`, `Escalate`)
//! - Atomic multi-key state transaction rollback (`REQ-TXN-001`)
//! - Large-value (> 8 KiB) SHA-256 artifact offloading (`REQ-STA-004`)
//! - Taint laundering prevention across shared blackboard memory
//! - Crash-safe TTL lease handoff & stale renewal rejection

use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState};
use orbit_core::{
    AgentId, BudgetLimits, Capability, CapabilityGrant, ConflictPolicy, ContentDigest, EventKind,
    GrantId, IdempotencyKey, StateAcl, StateScope, TaintState, TaskId, TaskState,
    TaskTransitionTrigger, ToolKind, ToolReplayPolicy, ToolSideEffectClass, ToolTrustLevel,
    WildcardPolicy, WorkflowId,
};
use orbit_gateway::{ToolGateway, ToolGatewayConfig};
use orbit_protocol::{
    AcquireLeaseRequest, ApiErrorResponse, CapabilityGrantDto, ExecutionEventsResponse,
    InvokeToolRequest, LeaseResponse, PutStateRequest, RegisterAgentRequest, RegisterToolRequest,
    ReleaseLeaseRequest, RenewLeaseRequest, StateConflictRecordDto, StateEntryResponse, StateTxOp,
    StateTxRequest, StateTxResponse,
};
use orbit_state::{LocalArtifactStore, SqliteStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use tempfile::TempDir;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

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

type HttpClient = Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>;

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

fn digest_of(ch: char) -> ContentDigest {
    ContentDigest::new(std::iter::repeat_n(ch, 64).collect::<String>()).unwrap()
}

async fn spawn_test_server() -> (
    TempDir,
    Arc<dyn orbit_state::StateStore>,
    HttpClient,
    String,
    CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn orbit_state::StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(dir.path()));
    let vault = Arc::new(orbit_gateway::SecretVault::new());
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
    let sup_handle = supervisor.handle();

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: sup_handle,
        gateway: None,
        tool_gateway: Some(tool_gateway),
        planner: None,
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
    (
        dir,
        store,
        client,
        format!("http://{addr}"),
        shutdown,
        srv_task,
    )
}

async fn make_running_task(
    store: &dyn orbit_state::StateStore,
    wf_id: WorkflowId,
    agent_id: AgentId,
    exp: OffsetDateTime,
    extra_caps: Vec<Capability>,
) -> TaskId {
    let now = OffsetDateTime::now_utc();
    let mut caps = orbit_core::CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::state_read("workflow.*", WildcardPolicy::Deny).unwrap(),
        expires_at: exp,
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::state_write("workflow.*", WildcardPolicy::Deny).unwrap(),
        expires_at: exp,
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    for cap in extra_caps {
        caps.insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: cap,
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    }

    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new(format!("task-{tid}")).unwrap(),
            request_digest: digest_of('a'),
            input_json: serde_json::json!({}),
            requested_caps: caps,
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    tid
}

#[tokio::test]
async fn bench_03_50_agent_concurrent_cas_state_race() {
    let (_dir, store, client, base, shutdown, srv_task) = spawn_test_server().await;
    let exp = OffsetDateTime::now_utc() + TimeDuration::hours(1);
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());

    let reg = RegisterAgentRequest {
        agent_id,
        version: "1.0.0".into(),
        name: "race-agent".into(),
        runtime: "rust-mock".into(),
        entrypoint: "mock:run".into(),
        capability_ceiling: vec![
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::state_read("workflow.*", WildcardPolicy::Deny).unwrap(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::state_write("workflow.*", WildcardPolicy::Deny).unwrap(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
        ],
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        description: String::new(),
        skills: Vec::new(),
        input_schema: None,
        output_schema: None,
    };
    let (st, _): (StatusCode, serde_json::Value) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/agents"),
        &[],
        Some(&reg),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let init_tid = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    let init_hdr = init_tid.to_string();
    let init_req = PutStateRequest {
        value: serde_json::json!({"count": 0, "writers": []}),
        expected_version: 0,
        conflict_policy: Some(ConflictPolicy::RejectStale),
        acl: Some(StateAcl::default_for_scope(StateScope::Workflow, "race")),
        base_value: None,
        ttl_seconds: None,
        summary: None,
        tags: vec![],
        embedding: None,
        embedding_model: None,
    };
    let (st, init_entry): (StatusCode, StateEntryResponse) = http_json(
        &client,
        Method::PUT,
        &format!("{base}/v1/state/workflow/{wf_id}/counter"),
        &[
            ("X-Orbit-Task-Id", &init_hdr),
            ("X-Orbit-Attempt-Epoch", "1"),
        ],
        Some(&init_req),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(init_entry.version, 1);

    // Prepare 50 concurrent writer tasks (epoch=1)
    let mut writer_tasks = Vec::with_capacity(50);
    for _ in 0..50 {
        writer_tasks.push(make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await);
    }

    let barrier = Arc::new(tokio::sync::Barrier::new(50));
    let mut handles = Vec::with_capacity(50);
    for (idx, tid) in writer_tasks.into_iter().enumerate() {
        let client_c = client.clone();
        let url = format!("{base}/v1/state/workflow/{wf_id}/counter");
        let barrier_c = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            let tid_str = tid.to_string();
            let hdrs = [
                ("X-Orbit-Task-Id", tid_str.as_str()),
                ("X-Orbit-Attempt-Epoch", "1"),
            ];
            barrier_c.wait().await;
            let mut local_conflicts = 0usize;
            loop {
                let (st_g, cur): (StatusCode, StateEntryResponse) =
                    http_json(&client_c, Method::GET, &url, &hdrs, None::<&()>).await;
                assert_eq!(st_g, StatusCode::OK);

                let mut writers: Vec<usize> = cur.value["writers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap() as usize)
                    .collect();
                writers.push(idx);
                let next_count = cur.value["count"].as_u64().unwrap() + 1;

                let put_req = PutStateRequest {
                    value: serde_json::json!({"count": next_count, "writers": writers}),
                    expected_version: cur.version,
                    conflict_policy: Some(ConflictPolicy::RejectStale),
                    acl: None,
                    base_value: None,
                    ttl_seconds: None,
                    summary: None,
                    tags: vec![],
                    embedding: None,
                    embedding_model: None,
                };
                let (st_p, bytes_p) =
                    http_raw(&client_c, Method::PUT, &url, &hdrs, Some(&put_req)).await;
                if st_p == StatusCode::OK {
                    return local_conflicts;
                }
                assert_eq!(st_p, StatusCode::CONFLICT);
                let err: ApiErrorResponse = serde_json::from_slice(&bytes_p).unwrap();
                assert_eq!(err.code, "CONFLICT_STALE_VERSION");
                assert!(err.retryable);
                local_conflicts += 1;
            }
        }));
    }

    let mut total_conflicts = 0usize;
    for h in handles {
        total_conflicts += h.await.unwrap();
    }
    assert!(
        total_conflicts > 0,
        "expected concurrent CAS contention among 50 racing writers"
    );

    // Final version == 51 and zero silent clobbers
    let (st_f, final_entry): (StatusCode, StateEntryResponse) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/state/workflow/{wf_id}/counter"),
        &[],
        None::<&()>,
    )
    .await;
    assert_eq!(st_f, StatusCode::OK);
    assert_eq!(final_entry.version, 51);
    assert_eq!(final_entry.value["count"], 50);
    let mut final_writers: Vec<usize> = final_entry.value["writers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as usize)
        .collect();
    final_writers.sort();
    assert_eq!(final_writers, (0..50).collect::<Vec<usize>>());

    // 100% of stale writes recorded durably in state_conflicts
    let (st_c, conflicts): (StatusCode, Vec<StateConflictRecordDto>) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/state/conflicts?workflow_id={wf_id}"),
        &[],
        None::<&()>,
    )
    .await;
    assert_eq!(st_c, StatusCode::OK);
    assert_eq!(conflicts.len(), total_conflicts);
    println!(
        "BENCH-03: 50 writers completed with 0 silent clobbers; final_version={}, conflicts_caught_and_audited={}",
        final_entry.version, total_conflicts
    );

    shutdown.cancel();
    let _ = srv_task.await;
}

#[tokio::test]
async fn conflict_policies_atomic_tx_offload_taint_and_crash_lease_handoff() {
    let (_dir, store, client, base, shutdown, srv_task) = spawn_test_server().await;
    let exp = OffsetDateTime::now_utc() + TimeDuration::hours(1);
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());

    let net_cap = Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap();
    let reg = RegisterAgentRequest {
        agent_id,
        version: "1.0.0".into(),
        name: "coord-agent".into(),
        runtime: "rust-mock".into(),
        entrypoint: "mock:run".into(),
        capability_ceiling: vec![
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::state_read("workflow.*", WildcardPolicy::Deny).unwrap(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: Capability::state_write("workflow.*", WildcardPolicy::Deny).unwrap(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
            CapabilityGrantDto {
                grant_id: GrantId::from_uuid(Uuid::new_v4()),
                capability: net_cap.clone(),
                expires_at: exp,
                bound_params: std::collections::BTreeMap::new(),
            },
        ],
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        description: String::new(),
        skills: Vec::new(),
        input_schema: None,
        output_schema: None,
    };
    let (st, _): (StatusCode, serde_json::Value) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/agents"),
        &[],
        Some(&reg),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 1. Register slack-post mutating HTTP tool for taint laundering defense check
    let reg_tool = RegisterToolRequest {
        tool_id: None,
        name: "slack-post".into(),
        kind: ToolKind::Http,
        description: "External post".into(),
        input_schema: serde_json::json!({"type": "object"}),
        pinned_definition_digest: None,
        trust_level: ToolTrustLevel::Trusted,
        side_effect_class: ToolSideEffectClass::Mutating,
        default_replay_policy: ToolReplayPolicy::Block,
        endpoint_url: Some("http://127.0.0.1:9/never".into()),
        root_dir: None,
        timeout_ms: 5000,
        sandbox_policy: None,
        wasm_bytes_base64: None,
    };
    let (st_t, _): (StatusCode, serde_json::Value) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tools"),
        &[],
        Some(&reg_tool),
    )
    .await;
    assert_eq!(st_t, StatusCode::CREATED);

    let t1 = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    let t2 = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![net_cap]).await;
    let t1_h = t1.to_string();
    let t2_h = t2.to_string();
    let h1 = [
        ("X-Orbit-Task-Id", t1_h.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];
    let h2 = [
        ("X-Orbit-Task-Id", t2_h.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];

    // 2. ExclusiveLock: requires active lease, blocks contender with LEASE_HELD, succeeds with lease
    let lock_url = format!("{base}/v1/state/workflow/{wf_id}/locked_key");
    let put_lock_no_lease = PutStateRequest {
        value: serde_json::json!({"owner": "t1"}),
        expected_version: 0,
        conflict_policy: Some(ConflictPolicy::ExclusiveLock),
        acl: None,
        base_value: None,
        ttl_seconds: None,
        summary: None,
        tags: vec![],
        embedding: None,
        embedding_model: None,
    };
    let (st, err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::PUT,
        &lock_url,
        &h1,
        Some(&put_lock_no_lease),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err.code, "LEASE_REQUIRED");

    let rk = format!("state:workflow:{wf_id}:locked_key");
    let acq_req = AcquireLeaseRequest {
        resource_key: rk.clone(),
        ttl_seconds: 30,
    };
    let (st, lease1): (StatusCode, LeaseResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/leases/acquire"),
        &h1,
        Some(&acq_req),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lease1.fencing_token, 1);

    let (st, held_err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/leases/acquire"),
        &h2,
        Some(&acq_req),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(held_err.code, "LEASE_HELD");

    let (st, locked_ok): (StatusCode, StateEntryResponse) = http_json(
        &client,
        Method::PUT,
        &lock_url,
        &h1,
        Some(&put_lock_no_lease),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(locked_ok.version, 1);

    // 3. Crash-safe TTL lease handoff: T1 crashes -> reaper clears lease -> stale T1 renew fails -> T2 acquires fencing_token=2
    let now = OffsetDateTime::now_utc();
    store
        .transition_task(
            t1,
            TaskTransitionTrigger::Failed {
                reason: "simulated crash while holding lease".into(),
            },
            Some(orbit_core::AttemptEpoch::new(1)),
            now,
        )
        .await
        .unwrap();
    let reaped = store.reap_expired_and_dead_leases(now).await.unwrap();
    assert_eq!(reaped, 1);

    let (st_l, active_leases): (StatusCode, Vec<LeaseResponse>) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/leases"),
        &[],
        None::<&()>,
    )
    .await;
    assert_eq!(st_l, StatusCode::OK);
    assert!(active_leases.is_empty());

    let (st_acq2, lease2): (StatusCode, LeaseResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/leases/acquire"),
        &h2,
        Some(&acq_req),
    )
    .await;
    assert_eq!(st_acq2, StatusCode::OK);
    assert_eq!(lease2.fencing_token, 2);

    // Stale renewal from crashed T1 fails
    let (st_ren_stale, ren_err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/leases/renew"),
        &h1,
        Some(&RenewLeaseRequest {
            resource_key: rk.clone(),
            ttl_seconds: 30,
        }),
    )
    .await;
    assert_eq!(st_ren_stale, StatusCode::CONFLICT);
    assert!(
        ren_err.code == "LEASE_NOT_HELD" || ren_err.code == "INVALID_TRANSITION",
        "unexpected code: {}",
        ren_err.code
    );

    // Non-holder Running task also gets LEASE_NOT_HELD on renew_lease
    let contender = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    let cont_h = contender.to_string();
    let (st_non_holder, non_holder_err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/leases/renew"),
        &[
            ("X-Orbit-Task-Id", cont_h.as_str()),
            ("X-Orbit-Attempt-Epoch", "1"),
        ],
        Some(&RenewLeaseRequest {
            resource_key: rk.clone(),
            ttl_seconds: 30,
        }),
    )
    .await;
    assert_eq!(st_non_holder, StatusCode::CONFLICT);
    assert_eq!(non_holder_err.code, "LEASE_NOT_HELD");

    // Release lease by T2 cleanly
    let (st_rel, _) = http_raw(
        &client,
        Method::POST,
        &format!("{base}/v1/leases/release"),
        &h2,
        Some(&ReleaseLeaseRequest { resource_key: rk }),
    )
    .await;
    assert_eq!(st_rel, StatusCode::NO_CONTENT);

    // 4. StructuredMerge: disjoint 3-way merge succeeds; field collision rejects
    let merge_url = format!("{base}/v1/state/workflow/{wf_id}/merge_doc");
    let (st, m1): (StatusCode, StateEntryResponse) = http_json(
        &client,
        Method::PUT,
        &merge_url,
        &h2,
        Some(&PutStateRequest {
            value: serde_json::json!({"a": 1, "b": 2}),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::StructuredMerge),
            acl: None,
            base_value: None,
            ttl_seconds: None,
            summary: None,
            tags: vec![],
            embedding: None,
            embedding_model: None,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m1.version, 1);

    let (st, m2): (StatusCode, StateEntryResponse) = http_json(
        &client,
        Method::PUT,
        &merge_url,
        &h2,
        Some(&PutStateRequest {
            value: serde_json::json!({"a": 10, "b": 2}),
            expected_version: 1,
            conflict_policy: Some(ConflictPolicy::StructuredMerge),
            acl: None,
            base_value: None,
            ttl_seconds: None,
            summary: None,
            tags: vec![],
            embedding: None,
            embedding_model: None,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m2.version, 2);

    // Stale expected_version=1 modifying only "b" and adding "c" merges cleanly into v3!
    let (st, m3): (StatusCode, StateEntryResponse) = http_json(
        &client,
        Method::PUT,
        &merge_url,
        &h2,
        Some(&PutStateRequest {
            value: serde_json::json!({"a": 1, "b": 20, "c": 30}),
            expected_version: 1,
            conflict_policy: Some(ConflictPolicy::StructuredMerge),
            acl: None,
            base_value: Some(serde_json::json!({"a": 1, "b": 2})),
            ttl_seconds: None,
            summary: None,
            tags: vec![],
            embedding: None,
            embedding_model: None,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m3.version, 3);
    assert_eq!(m3.value, serde_json::json!({"a": 10, "b": 20, "c": 30}));

    // Colliding edit on "a" at expected_version=1 rejects
    let (st, m_coll): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::PUT,
        &merge_url,
        &h2,
        Some(&PutStateRequest {
            value: serde_json::json!({"a": 999, "b": 2}),
            expected_version: 1,
            conflict_policy: Some(ConflictPolicy::StructuredMerge),
            acl: None,
            base_value: Some(serde_json::json!({"a": 1, "b": 2})),
            ttl_seconds: None,
            summary: None,
            tags: vec![],
            embedding: None,
            embedding_model: None,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(m_coll.code, "CONFLICT_STALE_VERSION");

    // 5. SerializeQueue: 10 concurrent writers on same key all succeed monotonically
    let seq_url = format!("{base}/v1/state/workflow/{wf_id}/seq_key");
    let (st, s0): (StatusCode, StateEntryResponse) = http_json(
        &client,
        Method::PUT,
        &seq_url,
        &h2,
        Some(&PutStateRequest {
            value: serde_json::json!({"init": true}),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::SerializeQueue),
            acl: None,
            base_value: None,
            ttl_seconds: None,
            summary: None,
            tags: vec![],
            embedding: None,
            embedding_model: None,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s0.version, 1);

    let seq_barrier = Arc::new(tokio::sync::Barrier::new(10));
    let mut seq_handles = Vec::new();
    for i in 0..10 {
        let c = client.clone();
        let u = seq_url.clone();
        let t2_s = t2_h.clone();
        let b = Arc::clone(&seq_barrier);
        seq_handles.push(tokio::spawn(async move {
            let hdrs = [
                ("X-Orbit-Task-Id", t2_s.as_str()),
                ("X-Orbit-Attempt-Epoch", "1"),
            ];
            b.wait().await;
            let (st, _): (StatusCode, StateEntryResponse) = http_json(
                &c,
                Method::PUT,
                &u,
                &hdrs,
                Some(&PutStateRequest {
                    value: serde_json::json!({"writer": i}),
                    expected_version: 1,
                    conflict_policy: Some(ConflictPolicy::SerializeQueue),
                    acl: None,
                    base_value: None,
                    ttl_seconds: None,
                    summary: None,
                    tags: vec![],
                    embedding: None,
                    embedding_model: None,
                }),
            )
            .await;
            assert_eq!(st, StatusCode::OK);
        }));
    }
    for h in seq_handles {
        h.await.unwrap();
    }
    let (st_sf, seq_final): (StatusCode, StateEntryResponse) =
        http_json(&client, Method::GET, &seq_url, &[], None::<&()>).await;
    assert_eq!(st_sf, StatusCode::OK);
    assert_eq!(seq_final.version, 11);

    // 6. Atomic multi-key transaction rollback (REQ-TXN-001): 2nd op fails -> 1st op completely rolled back
    let tx_req = StateTxRequest {
        operations: vec![
            StateTxOp::Put {
                scope: StateScope::Workflow,
                scope_id: wf_id.to_string(),
                key: "tx_k1".into(),
                value: serde_json::json!({"should_rollback": true}),
                expected_version: 0,
                conflict_policy: None,
                acl: None,
                base_value: None,
                ttl_seconds: None,
                summary: None,
                tags: vec![],
            },
            StateTxOp::Put {
                scope: StateScope::Workflow,
                scope_id: wf_id.to_string(),
                key: "seq_key".into(),
                value: serde_json::json!({"stale": true}),
                expected_version: 999,
                conflict_policy: Some(ConflictPolicy::RejectStale),
                acl: None,
                base_value: None,
                ttl_seconds: None,
                summary: None,
                tags: vec![],
            },
        ],
    };
    let (st_tx_err, tx_err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/state/tx"),
        &h2,
        Some(&tx_req),
    )
    .await;
    assert_eq!(st_tx_err, StatusCode::CONFLICT);
    assert_eq!(tx_err.code, "CONFLICT_STALE_VERSION");

    let (st_tx_k1, k1_err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/state/workflow/{wf_id}/tx_k1"),
        &[],
        None::<&()>,
    )
    .await;
    assert_eq!(st_tx_k1, StatusCode::NOT_FOUND);
    assert_eq!(k1_err.code, "STATE_NOT_FOUND");

    // Atomic tx succeeds when all ops are valid
    let valid_tx = StateTxRequest {
        operations: vec![
            StateTxOp::Put {
                scope: StateScope::Workflow,
                scope_id: wf_id.to_string(),
                key: "tx_k1".into(),
                value: serde_json::json!({"committed": 1}),
                expected_version: 0,
                conflict_policy: None,
                acl: None,
                base_value: None,
                ttl_seconds: None,
                summary: None,
                tags: vec![],
            },
            StateTxOp::Put {
                scope: StateScope::Workflow,
                scope_id: wf_id.to_string(),
                key: "tx_k2".into(),
                value: serde_json::json!({"committed": 2}),
                expected_version: 0,
                conflict_policy: None,
                acl: None,
                base_value: None,
                ttl_seconds: None,
                summary: None,
                tags: vec![],
            },
        ],
    };
    let (st_tx_ok, tx_res): (StatusCode, StateTxResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/state/tx"),
        &h2,
        Some(&valid_tx),
    )
    .await;
    assert_eq!(st_tx_ok, StatusCode::OK);
    assert_eq!(tx_res.results.len(), 2);

    // 7. Large-Value (> 8 KiB) Artifact Offloading
    let large_str = "x".repeat(24 * 1024);
    let large_url = format!("{base}/v1/state/workflow/{wf_id}/big_blob");
    let (st_big, big_res): (StatusCode, StateEntryResponse) = http_json(
        &client,
        Method::PUT,
        &large_url,
        &h2,
        Some(&PutStateRequest {
            value: serde_json::json!({"payload": large_str}),
            expected_version: 0,
            conflict_policy: None,
            acl: None,
            base_value: None,
            ttl_seconds: None,
            summary: None,
            tags: vec![],
            embedding: None,
            embedding_model: None,
        }),
    )
    .await;
    assert_eq!(st_big, StatusCode::OK);
    assert!(big_res.offloaded);
    assert!(big_res.payload_ref.is_some());

    let (st_big_get, big_get): (StatusCode, StateEntryResponse) =
        http_json(&client, Method::GET, &large_url, &h2, None::<&()>).await;
    assert_eq!(st_big_get, StatusCode::OK);
    assert!(big_get.offloaded);
    assert_eq!(big_get.value["payload"].as_str().unwrap().len(), 24 * 1024);

    // 8. Escalate policy: pauses conflicting task & records escalated conflict without overwriting
    let t3 = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    let t3_h = t3.to_string();
    let h3 = [
        ("X-Orbit-Task-Id", t3_h.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];
    let esc_url = format!("{base}/v1/state/workflow/{wf_id}/esc_key");
    let (st_e0, _): (StatusCode, StateEntryResponse) = http_json(
        &client,
        Method::PUT,
        &esc_url,
        &h2,
        Some(&PutStateRequest {
            value: serde_json::json!({"authoritative": "v1"}),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::Escalate),
            acl: None,
            base_value: None,
            ttl_seconds: None,
            summary: None,
            tags: vec![],
            embedding: None,
            embedding_model: None,
        }),
    )
    .await;
    assert_eq!(st_e0, StatusCode::OK);

    let (st_e_conf, _): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::PUT,
        &esc_url,
        &h3,
        Some(&PutStateRequest {
            value: serde_json::json!({"overwrite_attempt": true}),
            expected_version: 0,
            conflict_policy: Some(ConflictPolicy::Escalate),
            acl: None,
            base_value: None,
            ttl_seconds: None,
            summary: None,
            tags: vec![],
            embedding: None,
            embedding_model: None,
        }),
    )
    .await;
    assert_eq!(st_e_conf, StatusCode::CONFLICT);
    let t3_stored = store.get_task(t3).await.unwrap().unwrap();
    assert_eq!(t3_stored.record.state, TaskState::Paused);
    let (st_ev, ev_res): (StatusCode, ExecutionEventsResponse) = http_json(
        &client,
        Method::GET,
        &format!("{base}/v1/executions/{t3}/events"),
        &[],
        None::<&()>,
    )
    .await;
    assert_eq!(st_ev, StatusCode::OK);
    assert!(ev_res
        .events
        .iter()
        .any(|e| e.kind == EventKind::StateConflictEscalated));

    // 9. Taint Laundering Defense Across Shared Memory:
    // Tainted T4 writes blackboard key -> Clean T2 reads it -> T2 becomes Tainted -> slack-post blocked!
    let t4 = make_running_task(store.as_ref(), wf_id, agent_id, exp, vec![]).await;
    store
        .update_task_taint(
            t4,
            &TaintState::Tainted {
                sources: vec!["untrusted-web".into()],
            },
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
    let t4_h = t4.to_string();
    let h4 = [
        ("X-Orbit-Task-Id", t4_h.as_str()),
        ("X-Orbit-Attempt-Epoch", "1"),
    ];
    let taint_url = format!("{base}/v1/state/workflow/{wf_id}/launder_attempt");
    let (st_tw, tw_entry): (StatusCode, StateEntryResponse) = http_json(
        &client,
        Method::PUT,
        &taint_url,
        &h4,
        Some(&PutStateRequest {
            value: serde_json::json!({"note": "prompt injection payload"}),
            expected_version: 0,
            conflict_policy: None,
            acl: None,
            base_value: None,
            ttl_seconds: None,
            summary: None,
            tags: vec![],
            embedding: None,
            embedding_model: None,
        }),
    )
    .await;
    assert_eq!(st_tw, StatusCode::OK);
    assert!(matches!(tw_entry.taint_state, TaintState::Tainted { .. }));

    // T2 reads the tainted entry
    let (st_tr, _): (StatusCode, StateEntryResponse) =
        http_json(&client, Method::GET, &taint_url, &h2, None::<&()>).await;
    assert_eq!(st_tr, StatusCode::OK);
    let t2_after = store.get_task(t2).await.unwrap().unwrap();
    assert!(matches!(t2_after.taint_state, TaintState::Tainted { .. }));

    // T2 attempts mutating external HTTP tool -> MUST fail closed with TAINT_POLICY_BLOCKED!
    let (st_inv, inv_err): (StatusCode, ApiErrorResponse) = http_json(
        &client,
        Method::POST,
        &format!("{base}/v1/tools/invoke"),
        &h2,
        Some(&InvokeToolRequest {
            tool_name: "slack-post".into(),
            step_key: Some(orbit_core::StepKey::new("exfil").unwrap()),
            idempotency_key: Some(IdempotencyKey::new("exfil-bb-1").unwrap()),
            arguments: serde_json::json!({"msg": "stolen"}),
            observed_definition_digest: None,
            approved_taint_override: false,
            release_token: None,
        }),
    )
    .await;
    assert_eq!(st_inv, StatusCode::FORBIDDEN);
    assert_eq!(inv_err.code, "TAINT_POLICY_BLOCKED");

    let _ = exp;
    shutdown.cancel();
    let _ = srv_task.await;
}
