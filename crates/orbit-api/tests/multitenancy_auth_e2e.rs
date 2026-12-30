//! Phase 6 Step 6.1: Multi-Tenancy, RBAC, API-Key, OIDC/JWT & Tamper-Evident Audit Export E2E.

use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig};
use orbit_core::{
    compute_audit_bundle_digest, BudgetLimits, EventKind, ExecutionMode, Role, TenantId,
    TenantRecord, TenantStatus, WorkflowId,
};
use orbit_state::{CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

async fn spawn_test_server(auth_config: AuthConfig) -> (String, Arc<dyn StateStore>, TempDir) {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("auth.db"), false)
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
        auth_config,
        ui_dir: None,
        cors_origins: vec![],
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), store, dir)
}

async fn http_req(
    method: Method,
    url: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http();
    let mut builder = Request::builder().method(method).uri(url);
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = if let Some(b) = body {
        builder
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(b.to_string())))
            .unwrap()
    } else {
        builder.body(Full::new(Bytes::new())).unwrap()
    };
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json: Value =
        serde_json::from_slice(&bytes).unwrap_or(json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, json)
}

#[tokio::test]
async fn local_mode_default_requires_no_auth_and_reports_local() {
    let (base, _store, _dir) = spawn_test_server(AuthConfig::default()).await;
    let (st, health) = http_req(Method::GET, &format!("{base}/v1/health"), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(health["auth_mode"], "local");

    let agent_id = Uuid::new_v4();
    let (st, _) = http_req(
        Method::POST,
        &format!("{base}/v1/agents"),
        None,
        Some(json!({
            "agent_id": agent_id,
            "version": "1.0.0",
            "name": "local-agent",
            "runtime": "mock",
            "entrypoint": "mock:ok",
            "capability_ceiling": [],
            "default_budget": { "max_cost_nano_usd": 1000000 },
            "checkpoint_schema_version": 1
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
}

#[tokio::test]
async fn api_key_cross_tenant_isolation_rbac_revocation_and_suspension() {
    let (base, store, _dir) = spawn_test_server(AuthConfig {
        mode: AuthMode::ApiKey,
        oidc: OidcConfig::default(),
        worker_secret: None,
    })
    .await;

    let now = OffsetDateTime::now_utc();
    // Seed a bootstrap default admin key
    let (admin_key, admin_prefix, admin_hash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default_tenant(),
            name: "admin".into(),
            project_id: None,
            key_prefix: admin_prefix,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: admin_hash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();

    // Unauthenticated request -> 401
    let (st, err) = http_req(Method::GET, &format!("{base}/v1/tasks"), None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(err["code"], "UNAUTHENTICATED");

    // Create two tenants: acme & globex
    for tid in ["acme", "globex"] {
        let (st, _) = http_req(
            Method::POST,
            &format!("{base}/v1/tenants"),
            Some(&admin_key),
            Some(json!({ "tenant_id": tid, "display_name": tid })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    // Issue Developer key for acme, Viewer key for acme, and Admin key for globex
    let (_, acme_dev) = http_req(
        Method::POST,
        &format!("{base}/v1/auth/keys"),
        Some(&admin_key),
        Some(json!({ "tenant_id": "acme", "name": "acme-dev", "roles": ["developer"] })),
    )
    .await;
    let acme_dev_tok = acme_dev["plaintext_key"].as_str().unwrap().to_string();

    let (_, acme_viewer) = http_req(
        Method::POST,
        &format!("{base}/v1/auth/keys"),
        Some(&admin_key),
        Some(json!({ "tenant_id": "acme", "name": "acme-viewer", "roles": ["viewer"] })),
    )
    .await;
    let acme_viewer_tok = acme_viewer["plaintext_key"].as_str().unwrap().to_string();
    let acme_viewer_id = acme_viewer["key"]["key_id"].as_str().unwrap().to_string();

    let (_, globex_admin) = http_req(
        Method::POST,
        &format!("{base}/v1/auth/keys"),
        Some(&admin_key),
        Some(json!({ "tenant_id": "globex", "name": "globex-admin", "roles": ["admin"] })),
    )
    .await;
    let globex_tok = globex_admin["plaintext_key"].as_str().unwrap().to_string();

    // Viewer cannot create agents or submit tasks (403 PERMISSION_DENIED)
    let agent_id = Uuid::new_v4();
    let (st, err) = http_req(
        Method::POST,
        &format!("{base}/v1/agents"),
        Some(&acme_viewer_tok),
        Some(json!({
            "agent_id": agent_id,
            "version": "1.0.0",
            "name": "a",
            "runtime": "mock",
            "entrypoint": "mock:ok",
            "capability_ceiling": [],
            "default_budget": {},
            "checkpoint_schema_version": 1
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(err["code"], "PERMISSION_DENIED");

    // Developer in acme registers agent & submits task
    let (st, _) = http_req(
        Method::POST,
        &format!("{base}/v1/agents"),
        Some(&acme_dev_tok),
        Some(json!({
            "agent_id": agent_id,
            "version": "1.0.0",
            "name": "acme-agent",
            "runtime": "mock",
            "entrypoint": "mock:ok",
            "capability_ceiling": [],
            "default_budget": {},
            "checkpoint_schema_version": 1
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let wf_id = Uuid::new_v4();
    let (st, task_resp) = http_req(
        Method::POST,
        &format!("{base}/v1/tasks"),
        Some(&acme_dev_tok),
        Some(json!({
            "workflow_id": wf_id,
            "agent_id": agent_id,
            "agent_version": "1.0.0",
            "idempotency_key": "k-1",
            "input": { "hello": "world" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let acme_task_id = task_resp["task_id"].as_str().unwrap();

    // Globex cannot see acme's tasks or agents in lists, and gets 403 on direct ID access
    let (st, g_tasks) = http_req(
        Method::GET,
        &format!("{base}/v1/tasks"),
        Some(&globex_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(g_tasks["tasks"].as_array().unwrap().len(), 0);

    let (st, err) = http_req(
        Method::GET,
        &format!("{base}/v1/tasks/{acme_task_id}"),
        Some(&globex_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(err["code"], "TENANT_ACCESS_DENIED");

    // Revoke acme_viewer key -> immediate 401 API_KEY_INVALID
    let (st, _) = http_req(
        Method::DELETE,
        &format!("{base}/v1/auth/keys/{acme_viewer_id}?tenant_id=acme"),
        Some(&admin_key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, err) = http_req(
        Method::GET,
        &format!("{base}/v1/tasks"),
        Some(&acme_viewer_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(err["code"], "API_KEY_INVALID");

    // Suspend acme tenant -> acme_dev key immediately rejected with 403 TENANT_SUSPENDED
    let (st, _) = http_req(
        Method::PATCH,
        &format!("{base}/v1/tenants/acme"),
        Some(&admin_key),
        Some(json!({ "status": "suspended" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, err) = http_req(
        Method::GET,
        &format!("{base}/v1/tasks"),
        Some(&acme_dev_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(err["code"], "TENANT_SUSPENDED");
}

#[tokio::test]
async fn oidc_jwt_validation_and_tamper_evident_audit_export() {
    let secret = "super-secret-hs256-signing-key-32b";
    let (base, store, _dir) = spawn_test_server(AuthConfig {
        mode: AuthMode::Hybrid,
        oidc: OidcConfig {
            issuer: Some("https://idp.example.com".into()),
            audience: Some("orbit-api".into()),
            hs256_secret: Some(secret.into()),
            rs256_public_key_pem: None,
            tenant_claim: "tenant_id".into(),
            roles_claim: "roles".into(),
        },
        worker_secret: None,
    })
    .await;

    let now = OffsetDateTime::now_utc();
    store
        .create_tenant(&TenantRecord {
            tenant_id: TenantId::new("oidc-org").unwrap(),
            display_name: "OIDC Org".into(),
            status: TenantStatus::Active,
            quota: Default::default(),
            created_at: now,
        })
        .await
        .unwrap();

    let exp_future = (now + time::Duration::minutes(10)).unix_timestamp();
    let exp_past = (now - time::Duration::minutes(10)).unix_timestamp();

    let valid_jwt = encode(
        &Header::new(Algorithm::HS256),
        &json!({
            "sub": "alice@example.com",
            "iss": "https://idp.example.com",
            "aud": "orbit-api",
            "exp": exp_future,
            "tenant_id": "oidc-org",
            "roles": ["admin"]
        }),
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .unwrap();

    let expired_jwt = encode(
        &Header::new(Algorithm::HS256),
        &json!({
            "sub": "alice@example.com",
            "iss": "https://idp.example.com",
            "aud": "orbit-api",
            "exp": exp_past,
            "tenant_id": "oidc-org",
            "roles": ["admin"]
        }),
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .unwrap();

    let wrong_aud_jwt = encode(
        &Header::new(Algorithm::HS256),
        &json!({
            "sub": "alice@example.com",
            "iss": "https://idp.example.com",
            "aud": "wrong-aud",
            "exp": exp_future,
            "tenant_id": "oidc-org",
            "roles": ["admin"]
        }),
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .unwrap();

    // Expired & wrong audience rejected with 401
    let (st, _) = http_req(
        Method::GET,
        &format!("{base}/v1/tasks"),
        Some(&expired_jwt),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = http_req(
        Method::GET,
        &format!("{base}/v1/tasks"),
        Some(&wrong_aud_jwt),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Valid JWT succeeds & writes a tenant-scoped event
    let wf = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf, &BudgetLimits::default(), now)
        .await
        .unwrap();
    store
        .record_tenant_event(
            &TenantId::new("oidc-org").unwrap(),
            orbit_state::RecordEventParams {
                ts: now,
                workflow_id: wf,
                task_id: None,
                attempt_epoch: None,
                execution_mode: ExecutionMode::Live,
                kind: EventKind::TenantCreated,
                detail: json!({"note": "audit-check"}),
            },
        )
        .await
        .unwrap();

    let (st, audit) = http_req(
        Method::GET,
        &format!("{base}/v1/audit/export"),
        Some(&valid_jwt),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(audit["tenant_id"], "oidc-org");
    assert_eq!(audit["event_count"], 1);
    let reported_digest = audit["bundle_digest"].as_str().unwrap();

    // Recompute digest locally from returned EventItemDto JSONL and verify tampering breaks it
    let events_dtos: Vec<orbit_protocol::EventItemDto> =
        serde_json::from_value(audit["events"].clone()).unwrap();
    let mut jsonl = Vec::new();
    for ev in &events_dtos {
        jsonl.extend_from_slice(serde_json::to_string(ev).unwrap().as_bytes());
        jsonl.push(b'\n');
    }
    let recomputed = compute_audit_bundle_digest(&jsonl);
    assert_eq!(recomputed.as_str(), reported_digest);

    let mut tampered_events = events_dtos.clone();
    tampered_events[0].detail = json!({"note": "tampered"});
    let mut tampered_jsonl = Vec::new();
    for ev in &tampered_events {
        tampered_jsonl.extend_from_slice(serde_json::to_string(ev).unwrap().as_bytes());
        tampered_jsonl.push(b'\n');
    }
    let tampered = compute_audit_bundle_digest(&tampered_jsonl);
    assert_ne!(tampered.as_str(), reported_digest);
}

#[tokio::test]
async fn concurrent_submit_tasks_shared_new_workflow_same_tenant_and_cross_tenant_blocked() {
    let (base, store, _dir) = spawn_test_server(AuthConfig {
        mode: AuthMode::ApiKey,
        oidc: OidcConfig::default(),
        worker_secret: None,
    })
    .await;
    let now = OffsetDateTime::now_utc();

    let tenant_a = TenantId::new("u_fanout_a").unwrap();
    let tenant_b = TenantId::new("u_fanout_b").unwrap();
    for tid in [&tenant_a, &tenant_b] {
        store
            .create_tenant(&TenantRecord {
                tenant_id: tid.clone(),
                display_name: tid.to_string(),
                status: TenantStatus::Active,
                quota: Default::default(),
                created_at: now,
            })
            .await
            .unwrap();
    }

    let (key_a, prefix_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    let (key_b, prefix_b, hash_b) = orbit_api::auth::generate_orbit_api_key();
    for (tid, prefix, hash, name) in [
        (&tenant_a, prefix_a, hash_a, "key-a"),
        (&tenant_b, prefix_b, hash_b, "key-b"),
    ] {
        store
            .create_api_key(CreateApiKeyParams {
                key_id: Uuid::new_v4(),
                tenant_id: tid.clone(),
                name: name.into(),
                project_id: None,
                key_prefix: prefix,
                key_suffix: None,
                encrypted_secret_blob: None,
                key_hash_sha256: hash,
                roles: vec![Role::Admin],
                expires_at: None,
                created_at: now,
            })
            .await
            .unwrap();
    }

    let agent_a = Uuid::new_v4();
    let agent_b = Uuid::new_v4();
    let template_grant_id = Uuid::new_v4();
    let grant_exp = (now + time::Duration::hours(1))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let ceiling_grants = json!([{
        "grant_id": template_grant_id,
        "capability": { "kind": "state_read", "namespace": "*" },
        "expires_at": grant_exp
    }]);
    for (aid, key) in [(agent_a, &key_a), (agent_b, &key_b)] {
        let (st, _) = http_req(
            Method::POST,
            &format!("{base}/v1/agents"),
            Some(key),
            Some(json!({
                "agent_id": aid,
                "version": "1.0.0",
                "name": format!("agent-{aid}"),
                "runtime": "mock",
                "entrypoint": "mock:ok",
                "capability_ceiling": ceiling_grants,
                "default_budget": { "max_cost_nano_usd": 1_000_000 },
                "checkpoint_schema_version": 1
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    // 25 concurrent POST /v1/tasks sharing one brand-new workflow_id AND reusing template_grant_id
    let shared_wf = Uuid::new_v4();
    let mut set = tokio::task::JoinSet::new();
    for idx in 0..25usize {
        let url = format!("{base}/v1/tasks");
        let bearer = key_a.clone();
        let req_caps = ceiling_grants.clone();
        set.spawn(async move {
            http_req(
                Method::POST,
                &url,
                Some(&bearer),
                Some(json!({
                    "workflow_id": shared_wf,
                    "agent_id": agent_a,
                    "agent_version": "1.0.0",
                    "idempotency_key": format!("fanout-{idx}"),
                    "input": { "idx": idx },
                    "requested_capabilities": req_caps
                })),
            )
            .await
        });
    }

    let mut statuses = Vec::with_capacity(25);
    while let Some(res) = set.join_next().await {
        let (st, body) = res.unwrap();
        assert_eq!(st, StatusCode::CREATED, "unexpected status/body: {body}");
        statuses.push(st);
    }
    assert_eq!(statuses.len(), 25);

    // Cross-tenant access to that workflow_id from u_fanout_b MUST fail closed with 403 TENANT_ACCESS_DENIED
    let (st_b, body_b) = http_req(
        Method::POST,
        &format!("{base}/v1/tasks"),
        Some(&key_b),
        Some(json!({
            "workflow_id": shared_wf,
            "agent_id": agent_b,
            "agent_version": "1.0.0",
            "idempotency_key": "fanout-cross-tenant",
            "input": { "idx": 99 },
            "requested_capabilities": []
        })),
    )
    .await;
    assert_eq!(st_b, StatusCode::FORBIDDEN, "body: {body_b}");
    assert_eq!(body_b["code"], "TENANT_ACCESS_DENIED");
}
