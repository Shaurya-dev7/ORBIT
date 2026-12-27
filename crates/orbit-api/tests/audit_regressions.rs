//! Regression tests for AUDIT_REPORT.md Ticket 1 (#1, #2, #3, #4, #5, #19).

use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::auth::{hash_api_key, AuthConfig, AuthMode, OidcConfig};
use orbit_api::{build_router, AppState, OpsRuntimeState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, CapabilitySet, ContentDigest, CreditLedgerKind,
    EventKind, IdempotencyKey, Role, TaskId, TaskState, TaskTransitionTrigger, TenantId,
    TenantRecord, TenantStatus, WorkflowId,
};
use orbit_state::{
    CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams,
};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

async fn spawn_test_server(
    auth_config: AuthConfig,
    ops: OpsRuntimeState,
) -> (String, Arc<dyn StateStore>, TempDir) {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("audit.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(dir.path()));
    let sup_cfg = SupervisorConfig::new(
        "orbit_mock_worker".into(),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let sup_handle = supervisor.handle();
    let router = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: sup_handle,
        gateway: None,
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config,
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: Arc::new(ops),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (format!("http://{addr}"), store, dir)
}

async fn send_req(
    base: &str,
    method: Method,
    path: &str,
    bearer: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build_http();
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("{base}{path}"))
        .header("content-type", "application/json");
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let bytes = match body {
        Some(v) => Bytes::from(serde_json::to_vec(&v).unwrap()),
        None => Bytes::new(),
    };
    let resp = client
        .request(builder.body(Full::new(bytes)).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let raw = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&raw).unwrap_or_else(|_| json!({}));
    (status, json)
}

async fn seed_tenant_key(
    store: &Arc<dyn StateStore>,
    tenant_id: &str,
    roles: Vec<Role>,
    raw_key: &str,
) -> TenantId {
    let now = OffsetDateTime::now_utc();
    let tid = TenantId::new(tenant_id).unwrap();
    store
        .create_tenant(&TenantRecord {
            tenant_id: tid.clone(),
            display_name: tenant_id.to_string(),
            status: TenantStatus::Active,
            quota: orbit_core::TenantQuota::default(),
            created_at: now,
        })
        .await
        .unwrap();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tid.clone(),
            project_id: None,
            name: format!("key-{tenant_id}"),
            key_hash_sha256: hash_api_key(raw_key),
            key_prefix: raw_key[..12.min(raw_key.len())].to_string(),
            key_suffix: None,
            encrypted_secret_blob: None,
            roles,
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();
    tid
}

#[tokio::test]
async fn sse_idle_stream_sleeps_instead_of_busy_looping() {
    let (base, _store, _dir) =
        spawn_test_server(AuthConfig::default(), OpsRuntimeState::default()).await;
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build_http();
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!("{base}/v1/events/stream?poll_ms=500"))
        .body(Full::new(Bytes::new()))
        .unwrap();
    let resp = client.request(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body();

    // Wait 300ms: an idle SSE stream must NOT spin or emit events without new DB writes.
    let frame_res = tokio::time::timeout(std::time::Duration::from_millis(300), body.frame()).await;
    assert!(
        frame_res.is_err(),
        "idle SSE stream should sleep on poll_dur rather than spinning/emitting"
    );
}

#[tokio::test]
async fn rejected_submit_task_refunds_or_leaves_credits_unchanged_and_blocks_workflow_hijack() {
    let (base, store, _dir) = spawn_test_server(
        AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            ..Default::default()
        },
        OpsRuntimeState::default(),
    )
    .await;
    let now = OffsetDateTime::now_utc();
    let key_a = "orb_live_audit_tenant_a_0001";
    let key_b = "orb_live_audit_tenant_b_0002";
    let tid_a = seed_tenant_key(&store, "tenant_a", vec![Role::Admin], key_a).await;
    let tid_b = seed_tenant_key(&store, "tenant_b", vec![Role::Admin], key_b).await;

    // Seed credits for tenant_a
    let initial_balance = 10_000_000_000i64;
    store
        .credit_tenant_balance_idempotent(
            &tid_a,
            CreditLedgerKind::TopUp,
            initial_balance,
            Some("seed-a"),
            "seed",
            Some(true),
            now,
        )
        .await
        .unwrap();

    // #2: Submitting with a missing agent_id fails at store.submit_task; credits must be refunded.
    let wf_a = Uuid::new_v4();
    let (st_fail, _) = send_req(
        &base,
        Method::POST,
        "/v1/tasks",
        Some(key_a),
        &[],
        Some(json!({
            "workflow_id": wf_a,
            "agent_id": Uuid::new_v4(),
            "agent_version": "1.0.0",
            "idempotency_key": "missing-agent-1",
            "input": {}
        })),
    )
    .await;
    assert_eq!(st_fail, StatusCode::NOT_FOUND);
    let acct_a = store
        .get_or_create_credit_account(&tid_a, true, now)
        .await
        .unwrap();
    assert_eq!(
        acct_a.balance_nano_usd, initial_balance,
        "failed POST /v1/tasks must not consume tenant credits"
    );

    // #3: Create workflow owned by tenant_a, then attempt hijack from tenant_b -> 403 Forbidden
    store
        .ensure_workflow(WorkflowId::from_uuid(wf_a), &BudgetLimits::default(), now)
        .await
        .unwrap();
    store
        .set_workflow_tenant(WorkflowId::from_uuid(wf_a), &tid_a)
        .await
        .unwrap();

    let (st_hijack, _) = send_req(
        &base,
        Method::POST,
        "/v1/tasks",
        Some(key_b),
        &[],
        Some(json!({
            "workflow_id": wf_a,
            "agent_id": Uuid::new_v4(),
            "agent_version": "1.0.0",
            "idempotency_key": "hijack-1",
            "input": {}
        })),
    )
    .await;
    assert_eq!(st_hijack, StatusCode::FORBIDDEN);
    let owner = store
        .get_workflow_tenant(WorkflowId::from_uuid(wf_a))
        .await
        .unwrap();
    assert_eq!(
        owner,
        Some(tid_a),
        "workflow ownership must remain tenant_a"
    );
    let _ = tid_b;
}

#[tokio::test]
async fn admin_cancel_running_task_transitions_cleanly() {
    let (base, store, _dir) =
        spawn_test_server(AuthConfig::default(), OpsRuntimeState::default()).await;
    let now = OffsetDateTime::now_utc();
    let aid = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&AgentSpec {
            agent_id: aid,
            version: "1.0.0".into(),
            name: "cancel-test".into(),
            runtime: "mock".into(),
            entrypoint: "mock:run".into(),
            capability_ceiling: CapabilitySet::new(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf_id,
            agent_id: aid,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new("cancel-run-1").unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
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

    let (status, body) = send_req(
        &base,
        Method::POST,
        &format!("/v1/admin/tasks/{}/cancel", tid.as_uuid()),
        None,
        &[("x-admin-reason", "operator emergency stop")],
        Some(json!({ "reason": "operator emergency stop" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "admin cancel failed: {body:?}");
    assert_eq!(body["status"], "CANCELLED");
    let task_after = store.get_task(tid).await.unwrap().unwrap();
    assert_eq!(task_after.record.state, TaskState::Cancelled);
}

#[tokio::test]
async fn spoofed_x_forwarded_for_does_not_bypass_auth_fail_guard_by_default() {
    let ops = OpsRuntimeState {
        rate_limiter: Arc::new(orbit_api::rate_limit::ApiRateLimiter::new(
            orbit_api::rate_limit::ApiRateLimitConfig {
                requests_per_sec: 0,
                burst: 1,
                auth_fail_max_per_min: 2,
            },
        )),
        ..Default::default()
    };
    let (base, _store, _dir) = spawn_test_server(
        AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            ..Default::default()
        },
        ops,
    )
    .await;

    for i in 0..2 {
        let spoof = format!("10.0.0.{}", i + 1);
        let (st, _) = send_req(
            &base,
            Method::GET,
            "/v1/tasks",
            Some("orb_live_wrong_key"),
            &[("x-forwarded-for", &spoof)],
            None,
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }

    // 3rd bad auth attempt with a new spoofed X-Forwarded-For must still hit 429
    let (st_blocked, _) = send_req(
        &base,
        Method::GET,
        "/v1/tasks",
        Some("orb_live_wrong_key"),
        &[("x-forwarded-for", "192.168.99.99")],
        None,
    )
    .await;
    assert_eq!(st_blocked, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn cloud_guardrails_update_persists_tenant_scoped_audit_event() {
    let (base, store, _dir) = spawn_test_server(
        AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            ..Default::default()
        },
        OpsRuntimeState::default(),
    )
    .await;
    let key = "orb_live_audit_cloud_ev_001";
    let tid = seed_tenant_key(&store, "tenant_audit_ev", vec![Role::Admin], key).await;

    let (st, body) = send_req(
        &base,
        Method::PUT,
        "/v1/tenant/guardrails",
        Some(key),
        &[],
        Some(json!({
            "pii_mode": "redact",
            "pii_preset": "india_dpdp"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "guardrails update failed: {body:?}");

    let events = store.list_recent_audit_events(&tid, 20).await.unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.kind == EventKind::TenantGuardrailsUpdated),
        "expected TenantGuardrailsUpdated audit event to be persisted for tenant"
    );
}
