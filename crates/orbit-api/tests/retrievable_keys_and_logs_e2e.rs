//! E2E Tests: Retrievable Half-Hidden Project API Keys, Rotation, Multi-Key-Per-Project & Project Logs
//!
//! Covers:
//! 1. Multiple `orb_proj_...` keys on one project both authenticate; revoking A leaves B active.
//! 2. `GET /v1/auth/keys` returns half-hidden `masked_key` (`••••••••`) with zero plaintext secret.
//! 3. `POST /v1/tenants/{tid}/api-keys/{kid}/reveal`:
//!    - 200 for owning tenant admin with exact secret + `Cache-Control: no-store`
//!    - 403/404 for cross-tenant caller
//!    - 410 for revoked key
//!    - 409 for legacy key (`encrypted_secret_blob: None`)
//! 4. `POST /v1/tenants/{tid}/api-keys/{kid}/rotate`: revokes old key and mints working replacement.
//! 5. `GET /v1/tenants/{tid}/projects/{pid}/logs`: attributes usage by `api_key_id`, filters by
//!    `severity=critical` and `api_key_id`, reports accurate `critical_count`, leaks zero secrets.

use std::sync::Arc;

use axum::http::HeaderMap;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    OrbitClock, Role, TenantId, TenantQuota, TenantRecord, TenantStatus, VirtualClock,
};
use orbit_state::{
    ArtifactStore, CreateApiKeyParams, LocalArtifactStore, RecordGatewayUsageEventParams,
    SqliteStore, StateStore,
};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

async fn send_req(
    base_url: &str,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http();
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("{base_url}{path}"));
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        builder
            .body(Full::new(Bytes::from(serde_json::to_vec(&b).unwrap())))
            .unwrap()
    } else {
        builder.body(Full::new(Bytes::new())).unwrap()
    };
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, resp_headers, val)
}

struct TestRig {
    _dir: TempDir,
    base_url: String,
    store: Arc<dyn StateStore>,
    tenant_a: String,
    tenant_a_key: String,
    tenant_b_key: String,
    now: OffsetDateTime,
}

async fn setup_rig() -> TestRig {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("orbit_keys_logs.db");
    let store: Arc<dyn StateStore> = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let t0 = OffsetDateTime::now_utc();
    let clock_dyn: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(t0));
    let master_key = [0x42u8; 32];

    let tenant_a = "t_keys_a".to_string();
    let tid_a = TenantId::new(&tenant_a).unwrap();
    store
        .create_tenant(&TenantRecord {
            tenant_id: tid_a.clone(),
            display_name: "Tenant A".into(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: t0,
        })
        .await
        .unwrap();

    let (tenant_a_key, pfx_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tid_a.clone(),
            name: "tenant-a-admin".into(),
            project_id: None,
            key_prefix: pfx_a,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_a,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: t0,
        })
        .await
        .unwrap();

    let tenant_b = "t_keys_b".to_string();
    let tid_b = TenantId::new(&tenant_b).unwrap();
    store
        .create_tenant(&TenantRecord {
            tenant_id: tid_b.clone(),
            display_name: "Tenant B".into(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: t0,
        })
        .await
        .unwrap();

    let (tenant_b_key, pfx_b, hash_b) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tid_b,
            name: "tenant-b-admin".into(),
            project_id: None,
            key_prefix: pfx_b,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_b,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: t0,
        })
        .await
        .unwrap();

    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_vault_master_key(Some(master_key))
            .with_cloud_credits_enabled(false),
    );

    let app_state = AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: None,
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
        cors_origins: vec![],
        draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops,
    };

    let router = build_router(app_state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    TestRig {
        _dir: dir,
        base_url: format!("http://{addr}"),
        store,
        tenant_a,
        tenant_a_key,
        tenant_b_key,
        now: t0,
    }
}

#[tokio::test]
async fn retrievable_project_keys_rotation_and_isolation() {
    let rig = setup_rig().await;
    let auth_a = [("x-api-key", rig.tenant_a_key.as_str())];
    let auth_b = [("x-api-key", rig.tenant_b_key.as_str())];

    // 1. Create a project
    let (st, _, proj) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_a),
        &auth_a,
        Some(json!({ "name": "Alpha" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create project: {proj}");
    let project_id = proj["project_id"].as_str().unwrap().to_string();

    // 2. Create two project-locked keys on the same project
    let (st1, _, k1_resp) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/auth/keys",
        &auth_a,
        Some(json!({
            "tenant_id": rig.tenant_a,
            "name": "Cursor Prod",
            "project_id": project_id,
            "roles": ["operator"]
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED, "create k1: {k1_resp}");
    let k1_id = k1_resp["key"]["key_id"].as_str().unwrap().to_string();
    let k1_raw = k1_resp["plaintext_key"].as_str().unwrap().to_string();
    assert!(
        k1_raw.starts_with("orb_proj_"),
        "project key must use orb_proj_ prefix: {k1_raw}"
    );

    let (st2, _, k2_resp) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/auth/keys",
        &auth_a,
        Some(json!({
            "tenant_id": rig.tenant_a,
            "name": "GitHub CI",
            "project_id": project_id,
            "roles": ["operator"]
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED, "create k2: {k2_resp}");
    let k2_id = k2_resp["key"]["key_id"].as_str().unwrap().to_string();
    let k2_raw = k2_resp["plaintext_key"].as_str().unwrap().to_string();

    // 3. List endpoint returns masked_key only (zero plaintext secrets)
    let (lst_st, _, lst_body) = send_req(
        &rig.base_url,
        Method::GET,
        &format!("/v1/auth/keys?tenant_id={}", rig.tenant_a),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(lst_st, StatusCode::OK, "list keys: {lst_body}");
    let lst_str = lst_body.to_string();
    assert!(
        !lst_str.contains(&k1_raw),
        "list must never leak k1 raw key"
    );
    assert!(
        !lst_str.contains(&k2_raw),
        "list must never leak k2 raw key"
    );
    assert!(
        lst_str.contains("••••••••"),
        "list must include masked_key pattern"
    );

    // 4. Both keys authenticate; revoking k1 leaves k2 active
    let (ping1, _, _) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/models",
        &[("authorization", &format!("Bearer {k1_raw}"))],
        None,
    )
    .await;
    let (ping2, _, _) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/models",
        &[("authorization", &format!("Bearer {k2_raw}"))],
        None,
    )
    .await;
    assert_eq!(ping1, StatusCode::OK);
    assert_eq!(ping2, StatusCode::OK);

    // 5. Reveal owner -> 200 + Cache-Control: no-store + exact raw_key
    let (rev_st, rev_hdrs, rev_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/api-keys/{k1_id}/reveal", rig.tenant_a),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(rev_st, StatusCode::OK, "reveal k1: {rev_body}");
    assert_eq!(rev_body["api_key"].as_str(), Some(k1_raw.as_str()));
    let cc = rev_hdrs
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        cc.contains("no-store"),
        "reveal must set Cache-Control: no-store, got: {cc}"
    );

    // 6. Cross-tenant reveal -> 403 or 404
    let (x_st, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/api-keys/{k1_id}/reveal", rig.tenant_a),
        &auth_b,
        None,
    )
    .await;
    assert!(
        x_st == StatusCode::FORBIDDEN || x_st == StatusCode::NOT_FOUND,
        "cross-tenant reveal must be blocked, got {x_st}"
    );

    // 7. Legacy key without encrypted_secret_blob -> 409 Conflict
    let legacy_id = Uuid::new_v4();
    let (_, legacy_pfx, legacy_hash) = orbit_api::auth::generate_orbit_api_key();
    rig.store
        .create_api_key(CreateApiKeyParams {
            key_id: legacy_id,
            tenant_id: TenantId::new(&rig.tenant_a).unwrap(),
            name: "Legacy Unencrypted".into(),
            project_id: Some(project_id.clone()),
            key_prefix: legacy_pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: legacy_hash,
            roles: vec![Role::Operator],
            expires_at: None,
            created_at: rig.now,
        })
        .await
        .unwrap();
    let (leg_st, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/api-keys/{legacy_id}/reveal", rig.tenant_a),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(leg_st, StatusCode::CONFLICT);

    // 8. Rotate k1 -> revokes k1, returns new working key on same project, leaves k2 active
    let (rot_st, rot_hdrs, rot_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/api-keys/{k1_id}/rotate", rig.tenant_a),
        &auth_a,
        Some(json!({ "name": "Cursor Prod v2", "revoke_old": true })),
    )
    .await;
    assert_eq!(rot_st, StatusCode::CREATED, "rotate k1: {rot_body}");
    let rot_cc = rot_hdrs
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(rot_cc.contains("no-store"));
    let k1_new_raw = rot_body["plaintext_key"].as_str().unwrap().to_string();
    assert_ne!(k1_new_raw, k1_raw);

    // Revoked k1 reveal -> 410 Gone
    let (gone_st, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/api-keys/{k1_id}/reveal", rig.tenant_a),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(gone_st, StatusCode::GONE);

    // New rotated key and k2 both work
    let (new_ping, _, _) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/models",
        &[("authorization", &format!("Bearer {k1_new_raw}"))],
        None,
    )
    .await;
    let (k2_still_ping, _, _) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/models",
        &[("authorization", &format!("Bearer {k2_raw}"))],
        None,
    )
    .await;
    assert_eq!(new_ping, StatusCode::OK);
    assert_eq!(k2_still_ping, StatusCode::OK);

    // 9. Seed usage events & verify GET /v1/tenants/{tid}/projects/{pid}/logs
    let tid_a = TenantId::new(&rig.tenant_a).unwrap();
    rig.store
        .record_gateway_usage_event(RecordGatewayUsageEventParams {
            id: Uuid::new_v4().to_string(),
            tenant_id: tid_a.clone(),
            project_id: Some(project_id.clone()),
            api_key_id: Some(k2_id.clone()),
            provider_key_id: None,
            provider_key_name: Some("OpenAI Primary".into()),
            provider: "openai".into(),
            model: "gpt-6.2-sol".into(),
            status_code: 403,
            outcome: "error".into(),
            failover_attempts: 0,
            input_tokens: 100,
            output_tokens: 50,
            cached_tokens: 0,
            tokens_exact: true,
            estimated_provider_cost_nano_usd: 0,
            orbit_fee_nano_usd: 0,
            saved_nano_usd: 0,
            latency_ms: 4,
            task_id: None,
            attempt_epoch: None,
            error_code: Some("PROJECT_SCOPE_MISMATCH".into()),
            created_at: rig.now,
        })
        .await
        .unwrap();
    rig.store
        .record_gateway_usage_event(RecordGatewayUsageEventParams {
            id: Uuid::new_v4().to_string(),
            tenant_id: tid_a,
            project_id: Some(project_id.clone()),
            api_key_id: Some(k1_id.clone()),
            provider_key_id: None,
            provider_key_name: Some("Gemini Main".into()),
            provider: "gemini".into(),
            model: "gemini-4-neon".into(),
            status_code: 403,
            outcome: "error".into(),
            failover_attempts: 0,
            input_tokens: 100,
            output_tokens: 50,
            cached_tokens: 0,
            tokens_exact: true,
            estimated_provider_cost_nano_usd: 0,
            orbit_fee_nano_usd: 0,
            saved_nano_usd: 0,
            latency_ms: 12,
            task_id: None,
            attempt_epoch: None,
            error_code: Some("PROVIDER_KEY_MISSING".into()),
            created_at: rig.now,
        })
        .await
        .unwrap();

    let (logs_st, _, logs_body) = send_req(
        &rig.base_url,
        Method::GET,
        &format!(
            "/v1/tenants/{}/projects/{project_id}/logs?severity=critical&api_key_id={k2_id}",
            rig.tenant_a
        ),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(logs_st, StatusCode::OK, "logs: {logs_body}");
    assert_eq!(logs_body["critical_count"].as_u64(), Some(1));
    assert_eq!(logs_body["warning_count"].as_u64(), Some(1));
    assert_eq!(logs_body["logs"].as_array().unwrap().len(), 1);
    assert_eq!(logs_body["logs"][0]["severity"].as_str(), Some("critical"));
    assert_eq!(
        logs_body["logs"][0]["code"].as_str(),
        Some("PROJECT_SCOPE_MISMATCH")
    );
    assert_eq!(
        logs_body["logs"][0]["api_key_name"].as_str(),
        Some("GitHub CI")
    );
    assert!(!logs_body.to_string().contains(&k2_raw));
}

#[tokio::test]
async fn project_memory_crud_and_delete_revokes_keys_and_isolates_memory() {
    let rig = setup_rig().await;
    let auth_a = [("x-api-key", rig.tenant_a_key.as_str())];

    // 1. Create two isolated projects: alpha and beta
    let (sa, _, proj_a) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_a),
        &auth_a,
        Some(json!({ "name": "Alpha" })),
    )
    .await;
    assert_eq!(sa, StatusCode::CREATED);
    let pid_a = proj_a["project_id"].as_str().unwrap().to_string();

    let (sb, _, proj_b) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_a),
        &auth_a,
        Some(json!({ "name": "Beta" })),
    )
    .await;
    assert_eq!(sb, StatusCode::CREATED);
    let pid_b = proj_b["project_id"].as_str().unwrap().to_string();

    // 2. Mint a project-locked key on alpha
    let (sk, _, k_resp) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/auth/keys",
        &auth_a,
        Some(json!({
            "tenant_id": rig.tenant_a,
            "name": "Alpha Key",
            "project_id": pid_a,
            "roles": ["operator"]
        })),
    )
    .await;
    assert_eq!(sk, StatusCode::CREATED);
    let alpha_raw_key = k_resp["plaintext_key"].as_str().unwrap().to_string();

    // 3. Upsert memory/prompt entries on both alpha and beta
    let (ma, _, ma_body) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects/{pid_a}/memory", rig.tenant_a),
        &auth_a,
        Some(json!({
            "key": "system_prompt",
            "value": "You are Alpha assistant.",
            "pinned": true
        })),
    )
    .await;
    assert_eq!(ma, StatusCode::CREATED, "upsert alpha mem: {ma_body}");
    assert_eq!(ma_body["key"].as_str(), Some("system_prompt"));
    assert_eq!(
        ma_body["value_preview"].as_str(),
        Some("You are Alpha assistant.")
    );
    assert_eq!(ma_body["version"].as_u64(), Some(1));

    let (mb, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects/{pid_b}/memory", rig.tenant_a),
        &auth_a,
        Some(json!({
            "key": "system_prompt",
            "value": "You are Beta assistant.",
            "pinned": true
        })),
    )
    .await;
    assert_eq!(mb, StatusCode::CREATED);

    // 4. Add & delete a single memory key on alpha
    let (ma2, _, _) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects/{pid_a}/memory", rig.tenant_a),
        &auth_a,
        Some(json!({ "key": "temp_note", "value": "delete me" })),
    )
    .await;
    assert_eq!(ma2, StatusCode::CREATED);

    let (del_one, _, del_one_body) = send_req(
        &rig.base_url,
        Method::DELETE,
        &format!(
            "/v1/tenants/{}/projects/{pid_a}/memory/temp_note",
            rig.tenant_a
        ),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(del_one, StatusCode::OK);
    assert_eq!(del_one_body["deleted"].as_bool(), Some(true));

    // Verify GET alpha memory still has system_prompt only
    let (list_a, _, list_a_body) = send_req(
        &rig.base_url,
        Method::GET,
        &format!("/v1/tenants/{}/projects/{pid_a}/memory", rig.tenant_a),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(list_a, StatusCode::OK);
    assert_eq!(list_a_body["total_count"].as_u64(), Some(1));
    assert_eq!(
        list_a_body["entries"][0]["key"].as_str(),
        Some("system_prompt")
    );

    // 5. Delete alpha project -> revokes alpha key (401) & wipes only alpha memory
    let (del_proj, _, del_proj_body) = send_req(
        &rig.base_url,
        Method::DELETE,
        &format!("/v1/tenants/{}/projects/{pid_a}?force=true", rig.tenant_a),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(del_proj, StatusCode::OK, "delete project: {del_proj_body}");
    assert_eq!(del_proj_body["deleted"].as_bool(), Some(true));

    let (alpha_key_after, _, _) = send_req(
        &rig.base_url,
        Method::GET,
        "/v1/models",
        &[("authorization", &format!("Bearer {alpha_raw_key}"))],
        None,
    )
    .await;
    assert_eq!(
        alpha_key_after,
        StatusCode::UNAUTHORIZED,
        "deleted project's key must return 401 immediately"
    );

    // Beta's isolated memory MUST remain untouched
    let (list_b, _, list_b_body) = send_req(
        &rig.base_url,
        Method::GET,
        &format!("/v1/tenants/{}/projects/{pid_b}/memory", rig.tenant_a),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(list_b, StatusCode::OK);
    assert_eq!(list_b_body["total_count"].as_u64(), Some(1));
    assert_eq!(
        list_b_body["entries"][0]["value_preview"].as_str(),
        Some("You are Beta assistant.")
    );
}

#[tokio::test]
async fn spoofed_project_scope_mismatch_is_logged_as_critical_in_project_logs() {
    let rig = setup_rig().await;
    let auth_a = [("x-api-key", rig.tenant_a_key.as_str())];

    let (st_p, _, proj) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_a),
        &auth_a,
        Some(json!({ "name": "Real Project", "slug": "real-proj" })),
    )
    .await;
    assert_eq!(st_p, StatusCode::CREATED, "create proj: {proj}");
    let project_id = proj["project_id"].as_str().unwrap().to_string();

    let (st_k, _, k_resp) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/auth/keys",
        &auth_a,
        Some(json!({
            "tenant_id": rig.tenant_a,
            "name": "Locked Audit Key",
            "project_id": project_id,
            "roles": ["operator"]
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED, "create key: {k_resp}");
    let key_id = k_resp["key"]["key_id"].as_str().unwrap().to_string();
    let raw_key = k_resp["plaintext_key"].as_str().unwrap().to_string();

    // Send spoofed X-Orbit-Project header with project-locked orb_proj_ key
    let (st_spoof, _, spoof_body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[
            ("authorization", &format!("Bearer {raw_key}")),
            ("x-orbit-project", "wrong-slug"),
        ],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "spoof attempt"}]
        })),
    )
    .await;
    assert_eq!(st_spoof, StatusCode::FORBIDDEN, "spoof: {spoof_body}");
    assert_eq!(spoof_body["error"]["code"], "PROJECT_SCOPE_MISMATCH");

    // Verify CRITICAL entry is persisted under the key's REAL project_id with api_key_id populated
    let (st_logs, _, logs_body) = send_req(
        &rig.base_url,
        Method::GET,
        &format!(
            "/v1/tenants/{}/projects/{project_id}/logs?severity=critical",
            rig.tenant_a
        ),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(st_logs, StatusCode::OK, "logs: {logs_body}");
    assert!(
        logs_body["critical_count"].as_u64().unwrap_or(0) >= 1,
        "expected critical_count >= 1: {logs_body}"
    );
    let logs = logs_body["logs"].as_array().expect("logs array");
    assert!(
        logs.iter()
            .any(|l| l["code"] == "PROJECT_SCOPE_MISMATCH" && l["api_key_id"] == key_id),
        "expected PROJECT_SCOPE_MISMATCH attributed to real api_key_id: {logs_body}"
    );
}

#[tokio::test]
async fn project_budget_exhausted_402_is_logged_in_project_logs() {
    let rig = setup_rig().await;
    let auth_a = [("x-api-key", rig.tenant_a_key.as_str())];

    let (st_p, _, proj) = send_req(
        &rig.base_url,
        Method::POST,
        &format!("/v1/tenants/{}/projects", rig.tenant_a),
        &auth_a,
        Some(json!({
            "name": "Tight Cap Project",
            "slug": "tight-cap",
            "daily_budget_nano_usd": 1
        })),
    )
    .await;
    assert_eq!(st_p, StatusCode::CREATED, "create proj: {proj}");
    let project_id = proj["project_id"].as_str().unwrap().to_string();

    let (st_k, _, k_resp) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/auth/keys",
        &auth_a,
        Some(json!({
            "tenant_id": rig.tenant_a,
            "name": "Tight Cap Key",
            "project_id": project_id,
            "roles": ["operator"]
        })),
    )
    .await;
    assert_eq!(st_k, StatusCode::CREATED, "create key: {k_resp}");
    let key_id = k_resp["key"]["key_id"].as_str().unwrap().to_string();
    let raw_key = k_resp["plaintext_key"].as_str().unwrap().to_string();

    // Non-streaming /v1/chat/completions hits 402 PROJECT_BUDGET_EXHAUSTED
    let (st_chat, _, chat_body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/chat/completions",
        &[("authorization", &format!("Bearer {raw_key}"))],
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "over budget chat"}]
        })),
    )
    .await;
    assert_eq!(
        st_chat,
        StatusCode::PAYMENT_REQUIRED,
        "expected 402 on chat: {chat_body}"
    );
    assert_eq!(
        chat_body["error"]["code"]
            .as_str()
            .or_else(|| chat_body["code"].as_str()),
        Some("PROJECT_BUDGET_EXHAUSTED"),
        "unexpected 402 chat body: {chat_body}"
    );

    // Streaming /v1/responses also hits 402 PROJECT_BUDGET_EXHAUSTED
    let (st_resp, _, resp_body) = send_req(
        &rig.base_url,
        Method::POST,
        "/v1/responses",
        &[("authorization", &format!("Bearer {raw_key}"))],
        Some(json!({
            "model": "gpt-4o-mini",
            "stream": true,
            "input": "over budget responses stream"
        })),
    )
    .await;
    assert_eq!(
        st_resp,
        StatusCode::PAYMENT_REQUIRED,
        "expected 402 on responses stream: {resp_body}"
    );
    assert_eq!(
        resp_body["error"]["code"]
            .as_str()
            .or_else(|| resp_body["code"].as_str()),
        Some("PROJECT_BUDGET_EXHAUSTED"),
        "unexpected 402 responses body: {resp_body}"
    );

    // Verify both zero-cost 402 rejections appear in GET /projects/{id}/logs
    let (st_logs, _, logs_body) = send_req(
        &rig.base_url,
        Method::GET,
        &format!("/v1/tenants/{}/projects/{project_id}/logs", rig.tenant_a),
        &auth_a,
        None,
    )
    .await;
    assert_eq!(st_logs, StatusCode::OK, "logs: {logs_body}");
    let logs = logs_body["logs"].as_array().expect("logs array");
    let matching: Vec<_> = logs
        .iter()
        .filter(|l| {
            l["code"] == "PROJECT_BUDGET_EXHAUSTED"
                && l["http_status"].as_u64() == Some(402)
                && l["cost_nano_usd"].as_u64() == Some(0)
                && l["api_key_id"] == key_id
        })
        .collect();
    assert!(
        matching.len() >= 2,
        "expected >= 2 zero-cost 402 PROJECT_BUDGET_EXHAUSTED log entries attributed to api_key_id, got: {logs_body}"
    );
}
