use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    OrbitClock, Role, TenantId, TenantQuota, TenantRecord, TenantStatus, VirtualClock,
};
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::{Date, Month, Time};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn send_req(
    client: &Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    method: Method,
    url: &str,
    api_key: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(url);
    if let Some(k) = api_key {
        builder = builder.header("x-api-key", k);
    }
    let req_body = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(v.to_string()))
    } else {
        Full::new(Bytes::new())
    };
    let req = builder.body(req_body).expect("req");
    let res = client.request(req).await.expect("send");
    let status = res.status();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn team_invites_activation_checklist_and_public_status_e2e() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("team_b5.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

    let fixed_now = Date::from_calendar_date(2026, Month::December, 23)
        .unwrap()
        .with_time(Time::MIDNIGHT)
        .assume_utc();
    let clock_dyn: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(fixed_now));

    let (admin_key, pfx_adm, hash_adm) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default_tenant(),
            name: "platform-admin".into(),
            project_id: None,
            key_prefix: pfx_adm,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_adm,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: fixed_now,
        })
        .await
        .unwrap();

    let ta = TenantId::new("tenant_ind_team").unwrap();
    let tb = TenantId::new("tenant_org_team").unwrap();
    for (tid, name) in [(&ta, "Ind WS"), (&tb, "Org WS")] {
        store
            .create_tenant(&TenantRecord {
                tenant_id: tid.clone(),
                display_name: name.into(),
                status: TenantStatus::Active,
                quota: TenantQuota::default(),
                created_at: fixed_now,
            })
            .await
            .unwrap();
    }

    let (key_ind, pfx_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: ta.clone(),
            name: "ind-admin".into(),
            project_id: None,
            key_prefix: pfx_a,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_a,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: fixed_now,
        })
        .await
        .unwrap();

    let (key_org, pfx_b, hash_b) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tb.clone(),
            name: "org-admin".into(),
            project_id: None,
            key_prefix: pfx_b,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_b,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: fixed_now,
        })
        .await
        .unwrap();

    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_cloud_credits_enabled(true),
    );
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let store_dyn: Arc<dyn StateStore> = store.clone();
    let supervisor = Supervisor::new(Arc::clone(&store_dyn), sup_cfg);

    let app = build_router(AppState {
        store: store_dyn,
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
        draining: Arc::new(AtomicBool::new(false)),
        ops,
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>> =
        Client::builder(TokioExecutor::new()).build_http();
    let base = format!("http://{addr}");

    // 1. Individual tenant cannot create team invites (400 ORGANIZATION_REQUIRED)
    let (st, _) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        Some(&key_ind),
        Some(json!({
            "account_type": "individual",
            "workspace_name": "Solo WS",
            "onboarding_completed": true,
            "consent_accepted": true,
            "consent_version": "2026-12-v1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, err_ind) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenant/team/invites"),
        Some(&key_ind),
        Some(json!({ "email": "dev@acme.io", "role": "developer" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err_ind}");

    // 2. Organization admin creates invite -> receives one-time orb_inv_... token
    let (st, _) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        Some(&key_org),
        Some(json!({
            "account_type": "organization",
            "workspace_name": "Acme Org",
            "organization_name": "Acme Org Pvt Ltd",
            "onboarding_completed": true,
            "consent_accepted": true,
            "consent_version": "2026-12-v1",
            "actor_email": "founder@acme.io"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, inv_resp) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenant/team/invites"),
        Some(&key_org),
        Some(json!({
            "email": "dev@acme.io",
            "role": "developer",
            "invited_by_email": "founder@acme.io"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{inv_resp}");
    let raw_token = inv_resp["invite_token"].as_str().unwrap().to_string();
    assert!(raw_token.starts_with("orb_inv_"));

    // GET /v1/tenant/team MUST NOT expose raw invite token
    let (st, team_list) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/team"),
        Some(&key_org),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!team_list.to_string().contains(&raw_token));
    assert_eq!(team_list["members"].as_array().unwrap().len(), 1);
    let founder_member_id = team_list["members"][0]["member_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. Wrong email rejected (403)
    let (st, _) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/team/invites/accept"),
        Some(&admin_key),
        Some(json!({
            "invite_token": raw_token,
            "accepting_email": "attacker@evil.io"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 4. Matching email accepts invite -> added as developer
    let (st, acc) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/team/invites/accept"),
        Some(&admin_key),
        Some(json!({
            "invite_token": raw_token,
            "accepting_email": "DEV@acme.io"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{acc}");
    assert_eq!(acc["role"], "developer");
    assert_eq!(acc["tenant_id"], "tenant_org_team");

    // 5. Last Admin cannot be removed (400 LAST_ADMIN_PROTECTED)
    let (st, rem_err) = send_req(
        &client,
        Method::DELETE,
        &format!("/v1/tenant/team/members/{founder_member_id}")
            .replace("/v1", &format!("{base}/v1")),
        Some(&key_org),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{rem_err}");

    // 6. Activation checklist flips first_governed_request_received after usage debit
    let (st, act1) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/activation"),
        Some(&key_org),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(act1["onboarding_completed"], true);
    assert_eq!(act1["api_key_minted"], true);
    assert_eq!(act1["first_governed_request_received"], false);

    let (st, _) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenants/tenant_org_team/credits/topup"),
        Some(&admin_key),
        Some(json!({
            "amount_nano_usd": 1_000_000i64,
            "external_ref": "topup:test_1",
            "kind": "top_up",
            "description": "Prepaid topup before governed request",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    store
        .debit_tenant_credits_idempotent(
            &TenantId::new("tenant_org_team").unwrap(),
            500_000,
            "usage:test_1",
            "First governed request",
            false,
            fixed_now,
        )
        .await
        .unwrap();

    let (st, act2) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/activation"),
        Some(&key_org),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(act2["first_governed_request_received"], true);

    // 7. Unauthenticated GET /v1/public/status returns 200 with sanitized fields
    let (st, pub_st) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/public/status"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{pub_st}");
    assert_eq!(pub_st["status"], "operational");
    assert_eq!(pub_st["storage_healthy"], true);
    assert!(pub_st["version"].is_string());
}
