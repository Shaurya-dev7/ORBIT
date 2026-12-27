//! Phase A3 E2E Tests:
//! 1. Payment Webhook Delivery Log & 1-Click Idempotent Replay
//! 2. Unverified Webhook Replay Rejection (`400 WEBHOOK_SIGNATURE_UNVERIFIED`)
//! 3. Public Enterprise Lead Intake + Honeypot + Admin CRM
//! 4. Enterprise License Registry + Offline `orbit-keygen` CLI Generator
//! 5. Strict Global-Admin Isolation (`403 FORBIDDEN`) & Hash-Chained Audit Verification

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig, OpsRuntimeState};
use orbit_core::{
    inr_paise_to_nano_usd, OrbitClock, Role, TenantId, TenantQuota, TenantRecord, TenantStatus,
    VirtualClock,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, ProviderHealthRegistry, RateLimitConfig,
    RateLimitShaper, SecretVault, ToolGateway, ToolGatewayConfig,
};
use orbit_state::{ArtifactStore, CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

struct A3Harness {
    _dir: TempDir,
    base_url: String,
    default_admin_key: String,
    tenant_a_key: String,
}

async fn setup() -> A3Harness {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("orbit_admin_a3_test.db");
    let store = Arc::new(
        SqliteStore::connect(&db_path, false)
            .await
            .expect("open sqlite"),
    );
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(LocalArtifactStore::new(dir.path()));
    let now = OffsetDateTime::now_utc();
    let vclock = Arc::new(VirtualClock::new(now));
    let clock_dyn: Arc<dyn OrbitClock> = vclock.clone();

    let store_dyn: Arc<dyn StateStore> = store.clone();
    let gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store_dyn),
            GatewayConfig::default(),
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .expect("gateway")
        .with_health_registry(Arc::new(
            ProviderHealthRegistry::new(Default::default()).with_clock(clock_dyn.clone()),
        )),
    );
    let tool_gw = Arc::new(
        ToolGateway::new(
            Arc::clone(&store_dyn),
            Arc::clone(&artifacts),
            Arc::new(SecretVault::new()),
            ToolGatewayConfig::default(),
        )
        .expect("tool gateway"),
    );
    let sup_cfg = SupervisorConfig::new(
        dir.path().join("mock-worker"),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store_dyn), sup_cfg);

    let tenant_a = TenantId::new("tenant_a").expect("tenant_a");
    store
        .create_tenant(&TenantRecord {
            tenant_id: tenant_a.clone(),
            display_name: "Tenant A".to_string(),
            status: TenantStatus::Active,
            quota: TenantQuota::default(),
            created_at: now,
        })
        .await
        .expect("create tenant_a");

    let (default_admin_key, def_pfx, def_hash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default_tenant(),
            name: "global-admin".to_string(),
            project_id: None,
            key_prefix: def_pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: def_hash,
            roles: vec![Role::Admin],
            created_at: now,
            expires_at: None,
        })
        .await
        .expect("default key");

    let (tenant_a_key, a_pfx, a_hash) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tenant_a,
            name: "tenant-a-admin".to_string(),
            project_id: None,
            key_prefix: a_pfx,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: a_hash,
            roles: vec![Role::Admin],
            created_at: now,
            expires_at: None,
        })
        .await
        .expect("tenant_a key");

    let ops = Arc::new(
        OpsRuntimeState::from_env(AuthMode::ApiKey)
            .with_clock(clock_dyn)
            .with_sandbox_disabled_flag(tool_gw.sandbox_kill_switch_handle()),
    );
    let state = AppState {
        store: store_dyn,
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(gw),
        tool_gateway: Some(tool_gw),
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

    A3Harness {
        _dir: dir,
        base_url: format!("http://{addr}"),
        default_admin_key,
        tenant_a_key,
    }
}

async fn send_json(
    method: Method,
    url: &str,
    api_key: Option<&str>,
    reason: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = Client::builder(TokioExecutor::new()).build_http();
    let mut builder = Request::builder().method(method).uri(url);
    if let Some(key) = api_key {
        builder = builder.header("x-api-key", key);
    }
    if let Some(r) = reason {
        builder = builder.header("x-admin-reason", r);
    }
    let req_body = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(v.to_string()))
    } else {
        Full::new(Bytes::new())
    };
    let req = builder.body(req_body).expect("req");
    let resp = client.request(req).await.expect("http");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, json)
}

#[tokio::test]
async fn phase_a3_webhook_replay_leads_and_license_registry_e2e() {
    let h = setup().await;

    // 1. Strict Global-Admin Isolation on all A3 admin endpoints
    for (method, path) in [
        (Method::GET, "/v1/admin/webhooks/deliveries"),
        (Method::GET, "/v1/admin/enterprise/leads"),
        (Method::GET, "/v1/admin/enterprise/licenses"),
    ] {
        let (st, _) = send_json(
            method,
            &format!("{}{path}", h.base_url),
            Some(&h.tenant_a_key),
            None,
            None,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "path {path} must reject non-default admin"
        );
    }

    // 2. Webhook Delivery Log & 1-Click Idempotent Replay
    let expected_nano = inr_paise_to_nano_usd(200_000, 92_830).expect("fx");
    assert_eq!(expected_nano, 21_544_759_237);

    let (st, rec1) = send_json(
        Method::POST,
        &format!("{}/v1/admin/webhooks/deliveries", h.base_url),
        Some(&h.default_admin_key),
        None,
        Some(json!({
            "provider": "razorpay",
            "event_type": "payment.captured",
            "external_payment_id": "pay_001",
            "external_ref": "rzp:pay_001",
            "tenant_id": "tenant_a",
            "currency": "INR",
            "amount_minor_units": 200_000,
            "computed_nano_usd": expected_nano,
            "signature_verified": true,
            "status": "failed",
            "error_message": "orbitd restarting",
            "payload_sanitized_json": { "payment_id": "pay_001" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let delivery_id = rec1["delivery_id"]
        .as_str()
        .expect("delivery_id")
        .to_string();

    // First replay -> credits tenant once
    let (st, rep1) = send_json(
        Method::POST,
        &format!(
            "{}/v1/admin/webhooks/deliveries/{delivery_id}/replay",
            h.base_url
        ),
        Some(&h.default_admin_key),
        Some("Recover missed Razorpay top-up during restart"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rep1["credited_now"].as_bool(), Some(true));
    assert_eq!(rep1["new_balance_nano_usd"].as_i64(), Some(expected_nano));
    assert_eq!(rep1["delivery"]["status"].as_str(), Some("credited"));
    assert_eq!(rep1["delivery"]["replay_count"].as_u64(), Some(1));

    // Second replay of SAME delivery -> idempotent no-op, zero double credit
    let (st, rep2) = send_json(
        Method::POST,
        &format!(
            "{}/v1/admin/webhooks/deliveries/{delivery_id}/replay",
            h.base_url
        ),
        Some(&h.default_admin_key),
        Some("Verify idempotent replay"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rep2["credited_now"].as_bool(), Some(false));
    assert_eq!(rep2["new_balance_nano_usd"].as_i64(), Some(expected_nano));
    assert_eq!(rep2["delivery"]["status"].as_str(), Some("duplicate"));
    assert_eq!(rep2["delivery"]["replay_count"].as_u64(), Some(2));

    // Unverified webhook delivery -> replay rejected with 400 WEBHOOK_SIGNATURE_UNVERIFIED
    let (st, bad_rec) = send_json(
        Method::POST,
        &format!("{}/v1/admin/webhooks/deliveries", h.base_url),
        Some(&h.default_admin_key),
        None,
        Some(json!({
            "provider": "dodo",
            "event_type": "payment.unauthorized",
            "external_payment_id": "pay_bad",
            "external_ref": "dodo:pay_bad",
            "tenant_id": "tenant_a",
            "currency": "USD",
            "amount_minor_units": 2500,
            "computed_nano_usd": 25_000_000_000i64,
            "signature_verified": false,
            "status": "rejected"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let bad_id = bad_rec["delivery_id"].as_str().expect("bad_id");
    let (st, bad_rep) = send_json(
        Method::POST,
        &format!(
            "{}/v1/admin/webhooks/deliveries/{bad_id}/replay",
            h.base_url
        ),
        Some(&h.default_admin_key),
        Some("Attempt unverified replay"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_rep["code"].as_str(),
        Some("WEBHOOK_SIGNATURE_UNVERIFIED")
    );

    // 3. Public Enterprise Lead Intake + Honeypot + Admin CRM
    let (st, pub_lead) = send_json(
        Method::POST,
        &format!("{}/v1/public/enterprise-leads", h.base_url),
        None,
        None,
        Some(json!({
            "company_name": "Acme FinTech",
            "contact_name": "Jane Doe",
            "email": "jane@acme.io",
            "deployment_model": "vpc_self_hosted",
            "estimated_agents": 100,
            "compliance_needs": ["SOC2", "PCI-DSS"],
            "notes": "Need 14-day pilot"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let lead_id = pub_lead["lead_id"].as_str().expect("lead_id").to_string();

    // Honeypot submission -> 202 silent drop
    let (st, honey) = send_json(
        Method::POST,
        &format!("{}/v1/public/enterprise-leads", h.base_url),
        None,
        None,
        Some(json!({
            "company_name": "Spam Co",
            "contact_name": "Bot",
            "email": "bot@spam.example",
            "deployment_model": "vpc_self_hosted",
            "website": "https://spam.example"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert!(honey["lead_id"].is_null());

    let (st, leads_list) = send_json(
        Method::GET,
        &format!("{}/v1/admin/enterprise/leads", h.base_url),
        Some(&h.default_admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(leads_list["leads"].as_array().map(|a| a.len()), Some(1));

    let (st, updated_lead) = send_json(
        Method::PATCH,
        &format!("{}/v1/admin/enterprise/leads/{lead_id}", h.base_url),
        Some(&h.default_admin_key),
        Some("Approved 14-day VPC pilot"),
        Some(json!({ "status": "pilot_active", "assigned_tenant_id": "tenant_a" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(updated_lead["status"].as_str(), Some("pilot_active"));

    // 4. Enterprise License Registry + Offline orbit-keygen CLI Generator
    let (st, lic_res) = send_json(
        Method::POST,
        &format!("{}/v1/admin/enterprise/licenses", h.base_url),
        Some(&h.default_admin_key),
        Some("Issue 14-day Startup pilot metadata"),
        Some(json!({
            "kid": "k1",
            "subject": "Acme FinTech Pilot",
            "tier": "startup",
            "days": 14,
            "grace_hours": 24,
            "max_tenants": 3,
            "max_concurrent_tasks": 100,
            "features": ["byok", "sandbox"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(lic_res["commands"]["powershell"]
        .as_str()
        .unwrap_or("")
        .contains("orbit-keygen.exe issue"));
    assert!(lic_res["commands"]["bash"]
        .as_str()
        .unwrap_or("")
        .contains("orbit-keygen issue"));
    let reg_id = lic_res["license"]["registry_id"]
        .as_str()
        .expect("registry_id")
        .to_string();

    let (st, exp_list) = send_json(
        Method::GET,
        &format!(
            "{}/v1/admin/enterprise/licenses?expiring_within_days=30",
            h.base_url
        ),
        Some(&h.default_admin_key),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(exp_list["licenses"].as_array().map(|a| a.len()), Some(1));

    let (st, lic_patch) = send_json(
        Method::PATCH,
        &format!("{}/v1/admin/enterprise/licenses/{reg_id}", h.base_url),
        Some(&h.default_admin_key),
        Some("Provisioned GHCR pull token and recorded EULA"),
        Some(json!({ "ghcr_pull_token_issued": true, "eula_accepted": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lic_patch["ghcr_pull_token_issued"].as_bool(), Some(true));
    assert!(lic_patch["eula_accepted_at"].is_string());

    // 5. Audit Chain Intact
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
}

#[tokio::test]
async fn two_way_admin_credit_adjustment_and_zero_out_402_e2e() {
    let h = setup().await;

    // 1. Admin adds $10.00 (10_000_000_000 NanoUsd) with enforce_credits=true
    let (st, add_res) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/credits/adjust", h.base_url),
        Some(&h.default_admin_key),
        Some("Grant $10 pilot credit"),
        Some(json!({
            "amount_nano_usd": 10_000_000_000i64,
            "kind": "adjustment",
            "external_ref": "adj_add_10",
            "description": "Pilot $10 credit",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{add_res}");
    assert_eq!(
        add_res["balance_nano_usd"].as_i64(),
        Some(10_000_000_000i64)
    );

    // 2. Reject 0, negative non-adjustment, and over-deduction
    let (st, _) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/credits/adjust", h.base_url),
        Some(&h.default_admin_key),
        Some("Zero amount invalid"),
        Some(json!({
            "amount_nano_usd": 0,
            "kind": "adjustment",
            "external_ref": "adj_zero",
            "description": "Zero",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/credits/adjust", h.base_url),
        Some(&h.default_admin_key),
        Some("Negative top_up invalid"),
        Some(json!({
            "amount_nano_usd": -1_000_000_000i64,
            "kind": "top_up",
            "external_ref": "adj_bad_kind",
            "description": "Bad kind",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, over_res) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/credits/adjust", h.base_url),
        Some(&h.default_admin_key),
        Some("Attempt over-deduction"),
        Some(json!({
            "amount_nano_usd": -11_000_000_000i64,
            "kind": "adjustment",
            "external_ref": "adj_over_deduct",
            "description": "Over deduct",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{over_res}");
    assert!(
        over_res["message"]
            .as_str()
            .unwrap_or_default()
            .contains("INSUFFICIENT_BALANCE_FOR_DEDUCTION"),
        "{over_res}"
    );

    // 3. Admin deducts -$6.00 -> balance $4.00
    let (st, ded6_res) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/credits/adjust", h.base_url),
        Some(&h.default_admin_key),
        Some("Clawback $6 unused promo"),
        Some(json!({
            "amount_nano_usd": -6_000_000_000i64,
            "kind": "adjustment",
            "external_ref": "adj_deduct_6",
            "description": "Clawback $6",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ded6_res}");
    assert_eq!(
        ded6_res["balance_nano_usd"].as_i64(),
        Some(4_000_000_000i64)
    );
    assert_eq!(
        ded6_res["entry"]["amount_nano_usd"].as_i64(),
        Some(-6_000_000_000i64)
    );

    // 4. Admin deducts -$4.00 -> balance $0.00
    let (st, ded4_res) = send_json(
        Method::POST,
        &format!("{}/v1/admin/tenants/tenant_a/credits/adjust", h.base_url),
        Some(&h.default_admin_key),
        Some("Zero out remaining $4 balance"),
        Some(json!({
            "amount_nano_usd": -4_000_000_000i64,
            "kind": "adjustment",
            "external_ref": "adj_deduct_4",
            "description": "Zero out",
            "enforce_credits": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ded4_res}");
    assert_eq!(ded4_res["balance_nano_usd"].as_i64(), Some(0));

    // 5. Tenant's next governed call returns 402 TENANT_CREDITS_EXHAUSTED
    let (st, gate_res) = send_json(
        Method::POST,
        &format!("{}/v1/chat/completions", h.base_url),
        Some(&h.tenant_a_key),
        None,
        Some(json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "hello" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED, "{gate_res}");
    assert_eq!(gate_res["code"].as_str(), Some("TENANT_CREDITS_EXHAUSTED"));

    // 6. Audit chain remains valid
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
}
