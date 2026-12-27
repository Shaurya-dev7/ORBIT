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
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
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
    api_key: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, String, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(url)
        .header("x-api-key", api_key);
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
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
    let raw = String::from_utf8_lossy(&bytes).to_string();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, raw, val)
}

#[tokio::test]
async fn dpdp_export_consent_withdrawal_deletion_and_low_balance_claims_e2e() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("privacy_dsar.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));

    let fixed_now = Date::from_calendar_date(2026, Month::December, 23)
        .unwrap()
        .with_time(Time::MIDNIGHT)
        .assume_utc();
    let clock_dyn: Arc<dyn OrbitClock> = Arc::new(VirtualClock::new(fixed_now));
    let master_key = [0x55u8; 32];

    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store) as Arc<dyn StateStore>,
            GatewayConfig::default(),
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .unwrap()
        .with_vault_master_key(Some(master_key))
        .with_require_tenant_byok(true),
    );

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

    let ta = TenantId::new("tenant_dpdp_a").unwrap();
    let tb = TenantId::new("tenant_dpdp_b").unwrap();
    for (tid, name) in [(&ta, "Tenant A"), (&tb, "Tenant B")] {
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

    let (key_a, pfx_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: ta.clone(),
            name: "a-admin".into(),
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

    let (key_b, pfx_b, hash_b) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tb.clone(),
            name: "b-admin".into(),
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
            .with_vault_master_key(Some(master_key))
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

    // Setup Tenant A profile, BYOK key, credit top-up, and invoice
    let (st, _, _) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        &key_a,
        &[],
        Some(json!({
            "account_type": "organization",
            "workspace_name": "Alpha Corp",
            "workspace_slug": "alpha-corp",
            "organization_name": "Alpha Corp Pvt Ltd",
            "onboarding_completed": true,
            "consent_accepted": true,
            "consent_version": "2026-12-v1",
            "actor_email": "alpha@example.com",
            "billing": {
                "legal_entity_name": "Alpha Corp Pvt Ltd",
                "billing_email": "alpha@example.com",
                "country_code": "IN",
                "state_code": "21",
                "billing_address": "Secret Street 42",
                "phone": "+91-99999-99999",
                "gstin": "21ABCDE1234F1Z5"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/provider-keys/openai"),
        &key_a,
        &[],
        Some(json!({ "api_key": "sk-live-secret-9999" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Top up $3.00 (below $5.00 warning threshold) and issue an invoice
    let (st, _, _) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenants/tenant_dpdp_a/credits/topup"),
        &admin_key,
        &[],
        Some(json!({
            "amount_nano_usd": 3_000_000_000i64,
            "external_ref": "rzp:pay_a_1",
            "kind": "top_up",
            "description": "Low balance test top-up",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/billing/invoices/issue"),
        &admin_key,
        &[],
        Some(json!({
            "tenant_id": "tenant_dpdp_a",
            "external_ref": "rzp:pay_a_1",
            "provider": "razorpay",
            "external_payment_id": "pay_a_1",
            "currency": "INR",
            "amount_minor_units": 200000,
            "credited_nano_usd": 3_000_000_000i64
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Zero-Secret Data Export
    let (st, raw_exp, exp) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/privacy/export"),
        &key_a,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(exp["export_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(exp["invoices"].as_array().unwrap().len(), 1);
    assert_eq!(exp["byok_provider_hints"][0]["key_hint"], "sk-...9999");
    assert!(!raw_exp.contains("sk-live-secret-9999"));
    assert!(!raw_exp.contains(&key_a));

    // 4. Spam-Proof Low-Balance Alert Claiming
    let (st, _, c1) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/alerts/low-balance/claim"),
        &admin_key,
        &[],
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c1["alerts"].as_array().unwrap().len(), 1);
    assert_eq!(c1["alerts"][0]["alert_kind"], "low_balance_warning");
    assert_eq!(c1["alerts"][0]["recipient_email"], "alpha@example.com");

    // Second claim -> 0 alerts (watermark prevents spam)
    let (st, _, c2) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/alerts/low-balance/claim"),
        &admin_key,
        &[],
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c2["alerts"].as_array().unwrap().len(), 0);

    // Drop balance to $0.00 -> claimed ONCE as balance_exhausted
    let (st, _, _) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/tenants/tenant_dpdp_a/credits/adjust"),
        &admin_key,
        &[(
            "x-admin-reason",
            "Simulate balance exhaustion for alert claim test",
        )],
        Some(json!({
            "amount_nano_usd": -3_000_000_000i64,
            "kind": "adjustment",
            "external_ref": "adj:exhaust_1",
            "description": "Simulate exhaustion"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, c3) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/alerts/low-balance/claim"),
        &admin_key,
        &[],
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c3["alerts"].as_array().unwrap().len(), 1);
    assert_eq!(c3["alerts"][0]["alert_kind"], "balance_exhausted");

    // Top up $25.00 -> resets watermarks cleanly
    let (st, _, _) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenants/tenant_dpdp_a/credits/topup"),
        &admin_key,
        &[],
        Some(json!({
            "amount_nano_usd": 25_000_000_000i64,
            "external_ref": "rzp:pay_a_2",
            "kind": "top_up",
            "description": "Watermark reset top-up",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Consent Withdrawal on Tenant B (verify cross-tenant isolation & suspension)
    let (st, _, wd) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenant/privacy/withdraw-consent"),
        &key_b,
        &[],
        Some(json!({ "reason": "Testing DPDP withdrawal" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(wd["tenant_status"], "suspended");
    assert_eq!(wd["revoked_api_keys"], 1);

    // 3. Workspace Deletion & Immediate BYOK Shredding on Tenant A
    let (st, _, bad_del) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenant/privacy/delete-workspace"),
        &key_a,
        &[],
        Some(json!({ "confirmation": "wrong-slug" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_del}");

    let (st, _, del) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/tenant/privacy/delete-workspace"),
        &key_a,
        &[],
        Some(json!({ "confirmation": "alpha-corp", "reason": "Closing account" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{del}");
    assert_eq!(del["deleted_byok_keys"], 1);
    assert_eq!(del["revoked_api_keys"], 1);

    // Verify BYOK keys = 0, profile redacted, and billing_invoices still retained
    assert_eq!(store.list_tenant_provider_keys(&ta).await.unwrap().len(), 0);
    let prof_after = store.get_tenant_profile(&ta).await.unwrap().unwrap();
    assert_eq!(prof_after.workspace_name, "Deleted Workspace");
    assert_eq!(prof_after.billing.phone, None);
    assert_eq!(prof_after.billing.billing_address, None);
    assert!(prof_after.scheduled_purge_at.is_some());
    assert_eq!(
        store
            .list_tenant_billing_invoices(&ta, 10)
            .await
            .unwrap()
            .len(),
        1
    );

    // 5. Admin visibility surfaces deletion / withdrawal flags
    let (st, _, adm_list) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/admin/tenants"),
        &admin_key,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ta_row = adm_list["tenants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["tenant_id"] == "tenant_dpdp_a")
        .unwrap();
    assert_eq!(ta_row["consent_withdrawn"], true);
    assert!(ta_row["scheduled_purge_at"].is_string());
}
