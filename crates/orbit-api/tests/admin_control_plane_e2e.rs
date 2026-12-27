//! Phase A1 Super-Admin ("God Mode") Control Plane E2E Tests:
//! 1. Strict Global-Admin Isolation (non-default tenant admin -> 403 FORBIDDEN)
//! 2. Mandatory Audit Reason (`X-Admin-Reason` missing -> 400 ADMIN_REASON_REQUIRED)
//! 3. Zero-Knowledge BYOK & API Key Boundary (raw secrets never returned or audited)
//! 4. Tenant Suspend, Restore & Force-Revoke Enforcement
//! 5. Idempotent Credit Adjust & Overview Float
//! 6. Platform Settings & Public Site Config
//! 7. Tamper-Evident Audit Hash Chain Verification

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
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, ProviderHealthRegistry, RateLimitConfig,
    RateLimitShaper, SecretVault,
};
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

struct TestHarness {
    _dir: TempDir,
    base_url: String,
    default_admin_key: String,
    tenant_a_admin_key: String,
    tenant_a_key_id: String,
}

async fn setup() -> TestHarness {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("orbit_admin_test.db");
    let store = Arc::new(
        SqliteStore::connect(&db_path, false)
            .await
            .expect("open sqlite"),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

    let now = OffsetDateTime::now_utc();
    let vclock = Arc::new(VirtualClock::new(now));
    let clock_dyn: Arc<dyn OrbitClock> = vclock.clone();
    let master_key = [0x42u8; 32];

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store) as Arc<dyn StateStore>,
            GatewayConfig::default(),
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .expect("gateway")
        .with_vault_master_key(Some(master_key))
        .with_require_tenant_byok(true)
        .with_health_registry(Arc::new(
            ProviderHealthRegistry::new(Default::default()).with_clock(clock_dyn.clone()),
        )),
    );

    let (default_admin_key, default_prefix, default_hash) =
        orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default_tenant(),
            name: "platform-god-admin".to_string(),
            project_id: None,
            key_prefix: default_prefix,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: default_hash,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .expect("create default admin key");

    let tenant_a = TenantId::new("tenant_a").expect("tenant_a");
    store
        .create_tenant(&TenantRecord {
            tenant_id: tenant_a.clone(),
            display_name: "Customer A".to_string(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: now,
        })
        .await
        .expect("create tenant_a");

    let (tenant_a_admin_key, tenant_a_prefix, tenant_a_hash) =
        orbit_api::auth::generate_orbit_api_key();
    let tenant_a_key_id = Uuid::new_v4();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: tenant_a_key_id,
            tenant_id: tenant_a,
            name: "tenant-a-org-admin".to_string(),
            project_id: None,
            key_prefix: tenant_a_prefix,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: tenant_a_hash,
            roles: vec![Role::Admin, Role::Operator],
            expires_at: None,
            created_at: now,
        })
        .await
        .expect("create tenant_a admin key");

    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_vault_master_key(Some(master_key))
            .with_cloud_credits_enabled(true),
    );
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let store_dyn: Arc<dyn StateStore> = store;
    let supervisor = Supervisor::new(Arc::clone(&store_dyn), sup_cfg);

    let state = AppState {
        store: store_dyn,
        artifacts,
        gateway: Some(gw),
        supervisor: supervisor.handle(),
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            worker_secret: Some("test-worker-secret".to_string()),
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(AtomicBool::new(false)),
        ops,
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let router = build_router(state);
    tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });

    TestHarness {
        _dir: dir,
        base_url: format!("http://{addr}"),
        default_admin_key,
        tenant_a_admin_key,
        tenant_a_key_id: tenant_a_key_id.to_string(),
    }
}

async fn send_json(
    method: Method,
    url: &str,
    api_key: Option<&str>,
    reason: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();
    let mut builder = Request::builder()
        .method(method)
        .uri(url)
        .header("content-type", "application/json");
    if let Some(k) = api_key {
        builder = builder.header("x-api-key", k);
    }
    if let Some(r) = reason {
        builder = builder.header("x-admin-reason", r);
    }
    let bytes = match body {
        Some(v) => Bytes::from(serde_json::to_vec(&v).expect("json")),
        None => Bytes::new(),
    };
    let req = builder.body(Full::new(bytes)).expect("request");
    let resp = client.request(req).await.expect("response");
    let status = resp.status();
    let raw = resp.into_body().collect().await.expect("body").to_bytes();
    let parsed: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    (status, parsed)
}

#[tokio::test]
async fn super_admin_control_plane_e2e_security_and_audit() {
    let h = setup().await;

    // 1. Strict Global-Admin Isolation: tenant_a's Role::Admin key gets 403 FORBIDDEN
    let (st, _) = send_json(
        Method::GET,
        &format!("{}/v1/admin/overview", h.base_url),
        Some(&h.tenant_a_admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = send_json(
        Method::GET,
        &format!("{}/v1/admin/tenants", h.base_url),
        Some(&h.tenant_a_admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 2. Mandatory Audit Reason: missing X-Admin-Reason -> 400 ADMIN_REASON_REQUIRED
    let (st, body) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/status", h.base_url),
        Some(&h.default_admin_key),
        None,
        Some(json!({ "status": "suspended" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"].as_str(), Some("ADMIN_REASON_REQUIRED"));

    // 3. Zero-Knowledge BYOK & API Key Boundary
    let raw_byok_secret = "sk-live-secret-never-leak-987654";
    let (st, _) = send_json(
        Method::PUT,
        &format!("{}/v1/tenant/provider-keys/openai", h.base_url),
        Some(&h.tenant_a_admin_key),
        None,
        Some(json!({ "api_key": raw_byok_secret })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, detail) = send_json(
        Method::GET,
        &format!("{}/v1/admin/tenants/tenant_a", h.base_url),
        Some(&h.default_admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let detail_str = serde_json::to_string(&detail).expect("str");
    assert!(!detail_str.contains(raw_byok_secret), "raw BYOK leaked!");
    assert!(
        !detail_str.contains(&h.tenant_a_admin_key),
        "raw API key leaked!"
    );
    assert_eq!(
        detail["byok_keys"][0]["key_hint"].as_str(),
        Some("sk-...7654")
    );

    // 4. Tenant Suspend -> Rejected -> Restore -> Force-Revoke Key -> 401
    let (st, susp) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/status", h.base_url),
        Some(&h.default_admin_key),
        Some("Investigating anomalous burst"),
        Some(json!({ "status": "suspended" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(susp["tenant"]["status"].as_str(), Some("suspended"));

    let (st, _) = send_json(
        Method::GET,
        &format!("{}/v1/tenant/credits", h.base_url),
        Some(&h.tenant_a_admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, rest) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/status", h.base_url),
        Some(&h.default_admin_key),
        Some("Verified false alarm"),
        Some(json!({ "status": "active" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rest["tenant"]["status"].as_str(), Some("active"));

    let (st, _) = send_json(
        Method::POST,
        &format!(
            "{}/v1/admin/tenants/tenant_a/api-keys/{}/revoke",
            h.base_url, h.tenant_a_key_id
        ),
        Some(&h.default_admin_key),
        Some("Rotate compromised customer key"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send_json(
        Method::GET,
        &format!("{}/v1/tenant/credits", h.base_url),
        Some(&h.tenant_a_admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 5. Idempotent Credit Adjust ($25 twice -> balance increases once) & Overview Float
    let adjust_body = json!({
        "amount_nano_usd": 25_000_000_000i64,
        "kind": "starter_grant",
        "external_ref": "pilot_001",
        "description": "14-day pilot grant",
        "enforce_credits": true
    });
    let (st, adj1) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/credits/adjust", h.base_url),
        Some(&h.default_admin_key),
        Some("Grant 14-day pilot credit"),
        Some(adjust_body.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(adj1["balance_nano_usd"].as_i64(), Some(25_000_000_000));
    assert_eq!(adj1["idempotent_replay"].as_bool(), Some(false));

    let (st, adj2) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/credits/adjust", h.base_url),
        Some(&h.default_admin_key),
        Some("Idempotent retry"),
        Some(adjust_body),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(adj2["balance_nano_usd"].as_i64(), Some(25_000_000_000));
    assert_eq!(adj2["idempotent_replay"].as_bool(), Some(true));

    let (st, ov) = send_json(
        Method::GET,
        &format!("{}/v1/admin/overview", h.base_url),
        Some(&h.default_admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        ov["total_credit_float_nano_usd"].as_i64(),
        Some(25_000_000_000)
    );

    // 6. Platform Settings & Public Site Config
    let (st, _) = send_json(
        Method::PUT,
        &format!("{}/v1/admin/platform-settings", h.base_url),
        Some(&h.default_admin_key),
        Some("Enable waitlist and maintenance notice"),
        Some(json!({
            "signup_mode": "waitlist",
            "inr_per_usd_rate_millis": 93100,
            "announcement_banner": {
                "enabled": true,
                "message": "ORBIT Cloud Pilot Cohort #1 Open",
                "level": "promo"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, pub_cfg) = send_json(
        Method::GET,
        &format!("{}/v1/public/site-config", h.base_url),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pub_cfg["signup_mode"].as_str(), Some("waitlist"));
    assert_eq!(
        pub_cfg["announcement_banner"]["message"].as_str(),
        Some("ORBIT Cloud Pilot Cohort #1 Open")
    );

    // 7. Tamper-Evident Audit Hash Chain
    let (st, verify) = send_json(
        Method::GET,
        &format!("{}/v1/admin/audit-log/verify", h.base_url),
        Some(&h.default_admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(verify["verified"].as_bool(), Some(true));
    assert!(verify["total_entries"].as_u64().unwrap_or(0) >= 6);

    let (st, audit_resp) = send_json(
        Method::GET,
        &format!("{}/v1/admin/audit-log?limit=50", h.base_url),
        Some(&h.default_admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let audit_str = serde_json::to_string(&audit_resp).expect("audit str");
    assert!(
        !audit_str.contains(raw_byok_secret),
        "raw BYOK in audit log!"
    );
    assert!(
        !audit_str.contains(&h.tenant_a_admin_key),
        "raw API key in audit log!"
    );
}
