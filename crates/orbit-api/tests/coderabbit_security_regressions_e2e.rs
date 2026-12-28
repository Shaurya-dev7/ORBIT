//! CodeRabbit Audit Regression Tests:
//! - CR-01: Cross-tenant same-slug project memory isolation (list, delete key, clear, delete project)
//! - HI-01: `orb_proj_...` project-locked key isolation (`403 PROJECT_SCOPE_MISMATCH`)
//! - HI-02: Fail-fast `$0.00` credit refunds on streaming `/v1/chat/completions` and `/v1/responses`

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    CreditLedgerKind, OrbitClock, Role, TenantId, TenantQuota, TenantRecord, TenantStatus,
    VirtualClock,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

struct Harness {
    _dir: TempDir,
    base_url: String,
    store: Arc<dyn StateStore>,
}

async fn setup_harness() -> Harness {
    let dir = TempDir::new().expect("tempdir");
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit_cr.db"), false)
            .await
            .expect("sqlite"),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let now = OffsetDateTime::now_utc();
    let clock_dyn: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(now));
    let master_key = [0x33u8; 32];

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig::default(),
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .expect("gw")
        .with_vault_master_key(Some(master_key))
        .with_artifacts(Arc::clone(&artifacts))
        .with_require_tenant_byok(true),
    );
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_vault_master_key(Some(master_key))
            .with_cloud_credits_enabled(true),
    );

    let app_state = AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(gw),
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

    let router = build_router(app_state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });

    Harness {
        _dir: dir,
        base_url: format!("http://{addr}"),
        store,
    }
}

async fn make_tenant_and_key(
    store: &Arc<dyn StateStore>,
    tenant_str: &str,
    project_id: Option<&str>,
    seed_nano_usd: i64,
) -> (TenantId, String) {
    let tid = TenantId::new(tenant_str).expect("tid");
    let now = OffsetDateTime::now_utc();
    let _ = store
        .create_tenant(&TenantRecord {
            tenant_id: tid.clone(),
            display_name: tenant_str.to_string(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: now,
        })
        .await;
    if seed_nano_usd > 0 {
        store
            .credit_tenant_balance_idempotent(
                &tid,
                CreditLedgerKind::StarterGrant,
                seed_nano_usd,
                Some(&format!("seed-{tenant_str}")),
                "Test seed",
                Some(true),
                now,
            )
            .await
            .expect("seed credits");
    }
    let (raw, prefix, hash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tid.clone(),
            name: format!("key-{tenant_str}"),
            key_prefix: prefix,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash,
            roles: vec![Role::Admin],
            project_id: project_id.map(str::to_string),
            expires_at: None,
            created_at: now,
        })
        .await
        .expect("create key");
    (tid, raw)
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
        .expect("req");
    let resp = client.request(req).await.expect("send");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn cr01_cross_tenant_same_slug_memory_is_strictly_isolated() {
    let h = setup_harness().await;
    let (ta, key_a) = make_tenant_and_key(&h.store, "u_cr01_a", None, 0).await;
    let (tb, key_b) = make_tenant_and_key(&h.store, "u_cr01_b", None, 0).await;

    // Both tenants create a project with the EXACT same slug: "shared-prod".
    let (st_a, proj_a) = http_json(
        &h.base_url,
        Method::POST,
        &format!("/v1/tenants/{ta}/projects"),
        &key_a,
        Some(json!({ "name": "Shared Prod", "slug": "shared-prod" })),
    )
    .await;
    assert_eq!(st_a, StatusCode::CREATED, "proj_a: {proj_a}");
    let pid_a = proj_a["project_id"].as_str().unwrap();

    let (st_b, proj_b) = http_json(
        &h.base_url,
        Method::POST,
        &format!("/v1/tenants/{tb}/projects"),
        &key_b,
        Some(json!({ "name": "Shared Prod", "slug": "shared-prod" })),
    )
    .await;
    assert_eq!(st_b, StatusCode::CREATED, "proj_b: {proj_b}");
    let pid_b = proj_b["project_id"].as_str().unwrap();

    // Both write memory entries under the same key name.
    let (st, _) = http_json(
        &h.base_url,
        Method::POST,
        &format!("/v1/tenants/{ta}/projects/{pid_a}/memory"),
        &key_a,
        Some(json!({ "key": "system_rule", "value": "TENANT_A_SECRET_RULE" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = http_json(
        &h.base_url,
        Method::POST,
        &format!("/v1/tenants/{tb}/projects/{pid_b}/memory"),
        &key_b,
        Some(json!({ "key": "system_rule", "value": "TENANT_B_SECRET_RULE" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Tenant A sees ONLY its own memory entry.
    let (st, mem_a) = http_json(
        &h.base_url,
        Method::GET,
        &format!("/v1/tenants/{ta}/projects/{pid_a}/memory"),
        &key_a,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mem_a["total_count"], 1);
    assert_eq!(mem_a["entries"][0]["summary"], "TENANT_A_SECRET_RULE");

    // Clearing and deleting Tenant A's project leaves Tenant B's memory 100% intact.
    let (st, _) = http_json(
        &h.base_url,
        Method::DELETE,
        &format!("/v1/tenants/{ta}/projects/{pid_a}/memory"),
        &key_a,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = http_json(
        &h.base_url,
        Method::DELETE,
        &format!("/v1/tenants/{ta}/projects/{pid_a}?force=true"),
        &key_a,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, mem_b) = http_json(
        &h.base_url,
        Method::GET,
        &format!("/v1/tenants/{tb}/projects/{pid_b}/memory"),
        &key_b,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mem_b["total_count"], 1);
    assert_eq!(mem_b["entries"][0]["summary"], "TENANT_B_SECRET_RULE");
}

#[tokio::test]
async fn hi01_project_locked_key_cannot_access_sibling_project() {
    let h = setup_harness().await;
    let (tid, ws_key) = make_tenant_and_key(&h.store, "u_hi01_tenant", None, 0).await;

    let (st, proj_a) = http_json(
        &h.base_url,
        Method::POST,
        &format!("/v1/tenants/{tid}/projects"),
        &ws_key,
        Some(json!({ "name": "Proj A", "slug": "proj-a" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let pid_a = proj_a["project_id"].as_str().unwrap();

    let (st, proj_b) = http_json(
        &h.base_url,
        Method::POST,
        &format!("/v1/tenants/{tid}/projects"),
        &ws_key,
        Some(json!({ "name": "Proj B", "slug": "proj-b" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let pid_b = proj_b["project_id"].as_str().unwrap();

    let (_, key_a) = make_tenant_and_key(&h.store, "u_hi01_tenant", Some(pid_a), 0).await;

    // key_a can access proj_a.
    let (st, _) = http_json(
        &h.base_url,
        Method::GET,
        &format!("/v1/tenants/{tid}/projects/{pid_a}/memory"),
        &key_a,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // key_a MUST be rejected with 403 PROJECT_SCOPE_MISMATCH on every proj_b route.
    for (method, path, body) in [
        (
            Method::GET,
            format!("/v1/tenants/{tid}/projects/{pid_b}/memory"),
            None,
        ),
        (
            Method::POST,
            format!("/v1/tenants/{tid}/projects/{pid_b}/memory"),
            Some(json!({ "key": "x", "value": "y" })),
        ),
        (
            Method::DELETE,
            format!("/v1/tenants/{tid}/projects/{pid_b}/memory"),
            None,
        ),
        (
            Method::GET,
            format!("/v1/tenants/{tid}/projects/{pid_b}/logs"),
            None,
        ),
        (
            Method::PATCH,
            format!("/v1/tenants/{tid}/projects/{pid_b}"),
            Some(json!({ "name": "Hijacked" })),
        ),
        (
            Method::DELETE,
            format!("/v1/tenants/{tid}/projects/{pid_b}?force=true"),
            None,
        ),
    ] {
        let (st, body_resp) = http_json(&h.base_url, method, &path, &key_a, body).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected 403 on {path}, got {st}: {body_resp}"
        );
        assert_eq!(body_resp["code"], "PROJECT_SCOPE_MISMATCH");
    }
}

#[tokio::test]
async fn hi02_fail_fast_refunds_credits_on_streaming_chat_and_responses() {
    let h = setup_harness().await;
    let seed = 10_000_000_000i64; // $10.00
    let (tid, key) = make_tenant_and_key(&h.store, "u_hi02_refund", None, seed).await;

    // 1. Streaming /v1/chat/completions missing BYOK key -> 403, $0.00 charged.
    let (st, _) = http_json(
        &h.base_url,
        Method::POST,
        "/v1/chat/completions",
        &key,
        Some(json!({
            "model": "openai/gpt-4o-mini",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let acct = h
        .store
        .get_or_create_credit_account(&tid, true, OffsetDateTime::now_utc())
        .await
        .expect("acct");
    assert_eq!(
        acct.balance_nano_usd, seed,
        "streaming chat fail-fast must refund credits ($0.00 charged)"
    );

    // 2. Non-streaming /v1/responses missing BYOK key -> 403, $0.00 charged.
    let (st, _) = http_json(
        &h.base_url,
        Method::POST,
        "/v1/responses",
        &key,
        Some(json!({
            "model": "openai/gpt-4o-mini",
            "input": "hi"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let acct = h
        .store
        .get_or_create_credit_account(&tid, true, OffsetDateTime::now_utc())
        .await
        .expect("acct");
    assert_eq!(
        acct.balance_nano_usd, seed,
        "non-streaming responses fail-fast must refund credits ($0.00 charged)"
    );

    // 3. Streaming /v1/responses missing BYOK key -> 403, $0.00 charged.
    let (st, _) = http_json(
        &h.base_url,
        Method::POST,
        "/v1/responses",
        &key,
        Some(json!({
            "model": "openai/gpt-4o-mini",
            "stream": true,
            "input": "hi"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let acct = h
        .store
        .get_or_create_credit_account(&tid, true, OffsetDateTime::now_utc())
        .await
        .expect("acct");
    assert_eq!(
        acct.balance_nano_usd, seed,
        "streaming responses fail-fast must refund credits ($0.00 charged)"
    );
}

#[tokio::test]
async fn logical_state_grant_allows_project_locked_cas_race_and_keeps_isolation() {
    let h = setup_harness().await;
    let (tid, ws_key) = make_tenant_and_key(&h.store, "u_cas_logical", None, 0).await;

    let (st, proj_a) = http_json(
        &h.base_url,
        Method::POST,
        &format!("/v1/tenants/{tid}/projects"),
        &ws_key,
        Some(json!({ "name": "Proj A", "slug": "proj-a" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let pid_a = proj_a["project_id"].as_str().unwrap();

    let (st, proj_b) = http_json(
        &h.base_url,
        Method::POST,
        &format!("/v1/tenants/{tid}/projects"),
        &ws_key,
        Some(json!({ "name": "Proj B", "slug": "proj-b" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let pid_b = proj_b["project_id"].as_str().unwrap();

    let (_, key_a) = make_tenant_and_key(&h.store, "u_cas_logical", Some(pid_a), 0).await;
    let (_, key_b) = make_tenant_and_key(&h.store, "u_cas_logical", Some(pid_b), 0).await;

    let agent_id = Uuid::new_v4();
    let wf_id = Uuid::new_v4();
    let g_read = json!({
        "grant_id": Uuid::new_v4(),
        "capability": { "kind": "state_read", "scope": "workflow", "namespace": format!("workflow.{wf_id}.kyc.*") },
        "expires_at": "2030-01-01T00:00:00Z"
    });
    let g_write = json!({
        "grant_id": Uuid::new_v4(),
        "capability": { "kind": "state_write", "scope": "workflow", "namespace": format!("workflow.{wf_id}.kyc.*") },
        "expires_at": "2030-01-01T00:00:00Z"
    });

    // Register agent & submit task with logical (unprefixed) state capability grants.
    let (st, reg) = http_json(
        &h.base_url,
        Method::POST,
        "/v1/agents",
        &key_a,
        Some(json!({
            "agent_id": agent_id,
            "version": "1.0.0",
            "name": "cas-agent",
            "runtime": "python",
            "entrypoint": "cas:run",
            "capability_ceiling": [g_read, g_write],
            "default_budget": {},
            "checkpoint_schema_version": 1
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "register agent: {reg}");

    let (st, task_body) = http_json(
        &h.base_url,
        Method::POST,
        "/v1/tasks",
        &key_a,
        Some(json!({
            "workflow_id": wf_id,
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": "cas-logical-1",
            "priority": "normal",
            "input": { "ok": true },
            "requested_capabilities": [g_read, g_write]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "submit task: {task_body}");
    let task_id_str = task_body["task_id"].as_str().unwrap();
    let task_uuid = Uuid::parse_str(task_id_str).unwrap();
    let task_id = orbit_core::TaskId::from_uuid(task_uuid);

    // Transition task to Running so CAS writes execute under live attempt_epoch.
    let dispatched = h
        .store
        .transition_task(
            task_id,
            orbit_core::TaskTransitionTrigger::Dispatched,
            None,
            OffsetDateTime::now_utc(),
        )
        .await
        .expect("dispatch task");
    let epoch = dispatched.attempt_epoch.as_u64().to_string();

    let put_with_headers = |value: Value, expected_version: u64, bearer: String, ep: String| {
        let base_url = h.base_url.clone();
        let tid_hdr = task_id_str.to_string();
        let path = format!("/v1/state/workflow/{wf_id}/kyc.doc_1");
        async move {
            let client = Client::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();
            let payload = serde_json::to_vec(
                &json!({ "value": value, "expected_version": expected_version }),
            )
            .unwrap();
            let req = Request::builder()
                .method(Method::PUT)
                .uri(format!("{base_url}{path}"))
                .header("authorization", format!("Bearer {bearer}"))
                .header("content-type", "application/json")
                .header("x-orbit-task-id", tid_hdr)
                .header("x-orbit-attempt-epoch", ep)
                .body(Full::new(Bytes::from(payload)))
                .unwrap();
            let resp = client.request(req).await.unwrap();
            let status = resp.status();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            (status, json)
        }
    };

    // Initial write succeeds using logical grant (no proj:<slug>: needed in grant).
    let (st, w0) = put_with_headers(json!({ "v": 0 }), 0, key_a.clone(), epoch.clone()).await;
    assert_eq!(st, StatusCode::OK, "initial CAS write: {w0}");
    assert_eq!(w0["version"], 1);
    assert_eq!(w0["key"], "kyc.doc_1", "logical key must be returned");

    // 5 concurrent writes all expecting version=1 -> exact 1x 200 (version=2) & 4x 409.
    let mut handles = Vec::new();
    for i in 0..5 {
        handles.push(tokio::spawn(put_with_headers(
            json!({ "racer": i }),
            1,
            key_a.clone(),
            epoch.clone(),
        )));
    }
    let mut ok_count = 0usize;
    let mut conflict_count = 0usize;
    for hnd in handles {
        let (st, body) = hnd.await.unwrap();
        if st == StatusCode::OK {
            ok_count += 1;
            assert_eq!(body["version"], 2);
        } else if st == StatusCode::CONFLICT {
            conflict_count += 1;
        } else {
            panic!("unexpected CAS status {st}: {body}");
        }
    }
    assert_eq!(ok_count, 1, "expected exactly 1 winning CAS write");
    assert_eq!(conflict_count, 4, "expected exactly 4 CAS conflicts");

    // Project B cannot see Project A's kyc.doc_1 (storage isolation preserved under proj:proj-a:).
    let (st_b, _) = http_json(
        &h.base_url,
        Method::GET,
        &format!("/v1/state/workflow/{wf_id}/kyc.doc_1"),
        &key_b,
        None,
    )
    .await;
    assert_eq!(
        st_b,
        StatusCode::NOT_FOUND,
        "proj_b must not see proj_a's kyc.doc_1"
    );
}

#[tokio::test]
async fn inbound_pii_refuse_returns_422_on_non_streaming_and_blocks_streaming_sse() {
    use axum::{routing::post, Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let stream_hits = Arc::new(AtomicUsize::new(0));
    let stream_hits_srv = Arc::clone(&stream_hits);
    let mock_app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let stream_hits_c = Arc::clone(&stream_hits_srv);
            async move {
                if body.get("stream").and_then(|v| v.as_bool()).unwrap_or(false) {
                    stream_hits_c.fetch_add(1, Ordering::SeqCst);
                    let sse = "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Your SSN is \"}}]}\n\n\
data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"123-45-6789.\"}}]}";
                    axum::response::Response::builder()
                        .status(200)
                        .header("content-type", "text/event-stream")
                        .body(axum::body::Body::from(sse))
                        .unwrap()
                } else {
                    axum::response::Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(
                            json!({
                                "id": "chatcmpl-pii-test",
                                "object": "chat.completion",
                                "model": "mock-pii",
                                "choices": [{
                                    "index": 0,
                                    "message": {
                                        "role": "assistant",
                                        "content": "Your SSN is 123-45-6789."
                                    },
                                    "finish_reason": "stop"
                                }],
                                "usage": { "prompt_tokens": 5, "completion_tokens": 6, "total_tokens": 11 }
                            })
                            .to_string(),
                        ))
                        .unwrap()
                }
            }
        }),
    );
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app).await;
    });

    let dir = TempDir::new().expect("tempdir");
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit_pii.db"), false)
            .await
            .expect("sqlite"),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let now = OffsetDateTime::now_utc();
    let master_key = [0x44u8; 32];
    let gw_cfg = GatewayConfig {
        upstream_url: format!("http://{mock_addr}/v1"),
        provider_name: "openai".to_string(),
        ..Default::default()
    };
    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            gw_cfg,
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .expect("gw")
        .with_vault_master_key(Some(master_key))
        .with_artifacts(Arc::clone(&artifacts))
        .with_require_tenant_byok(false)
        .with_pii_policy(orbit_core::PiiPolicyConfig {
            enabled: true,
            preset: orbit_core::PiiRegionPreset::Hipaa,
            action: orbit_core::PiiAction::Refuse,
            scan_outbound: false,
            scan_inbound: true,
            ..Default::default()
        }),
    );
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(Arc::new(VirtualClock::new(now)))
            .with_vault_master_key(Some(master_key)),
    );
    let app_state = AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(gw),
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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(app_state)).await;
    });

    let (_tid, key) = make_tenant_and_key(&store, "tenant_pii_refuse", None, 0).await;

    // 1. Non-streaming inbound Refuse MUST return 422 PII_POLICY_BLOCKED (never 200 OK!)
    let (st_ns, body_ns) = http_json(
        &base_url,
        Method::POST,
        "/v1/chat/completions",
        &key,
        Some(json!({
            "model": "openai:mock-pii",
            "messages": [{"role": "user", "content": "Say hi."}],
            "stream": false
        })),
    )
    .await;
    assert_eq!(st_ns, StatusCode::UNPROCESSABLE_ENTITY, "body={body_ns}");
    assert_eq!(body_ns["code"], "PII_POLICY_BLOCKED");
    assert!(!body_ns.to_string().contains("123-45-6789"));

    // 2. Streaming SSE inbound Refuse MUST NOT leak raw SSN even on tail frame without trailing \n\n
    let client = Client::builder(TokioExecutor::new()).build_http();
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("{base_url}/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .body(Full::new(Bytes::from(
            json!({
                "model": "openai:mock-pii",
                "messages": [{"role": "user", "content": "Say hi."}],
                "stream": true
            })
            .to_string(),
        )))
        .unwrap();
    let resp = client.request(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    // Read frames incrementally and retain received bytes even if the stream errors on PII refusal.
    let mut received = Vec::new();
    let mut body = resp.into_body();
    let mut _saw_err = false;
    while let Some(frame_res) = body.frame().await {
        match frame_res {
            Ok(frame) => {
                if let Ok(data) = frame.into_data() {
                    received.extend_from_slice(&data);
                }
            }
            Err(_) => {
                _saw_err = true;
                break;
            }
        }
    }
    assert!(
        stream_hits.load(Ordering::SeqCst) >= 1,
        "streaming upstream mock must have been called"
    );
    let raw_sse = String::from_utf8_lossy(&received);
    assert!(
        !raw_sse.contains("123-45-6789"),
        "streaming SSE leaked raw SSN: {raw_sse}"
    );
}
