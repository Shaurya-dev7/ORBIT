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
    api_key: &str,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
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
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn billing_orders_and_cgst_rule46_sequential_invoicing_e2e() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("billing_e2e.db"), false)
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

    let ta = TenantId::new("tenant_ka").unwrap();
    let tb = TenantId::new("tenant_od").unwrap();
    for (tid, name) in [(&ta, "Tenant KA"), (&tb, "Tenant OD")] {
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

    let (ka_key, pfx_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: ta,
            name: "ka-admin".into(),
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

    let (kb_key, pfx_b, hash_b) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tb,
            name: "od-admin".into(),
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

    // 1. Set Karnataka GSTIN profile on tenant_ka and Odisha state on tenant_od
    let (st, _) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        &ka_key,
        &[],
        Some(json!({
            "account_type": "organization",
            "workspace_name": "KA Startup",
            "organization_name": "KA Startup Pvt Ltd",
            "onboarding_completed": true,
            "consent_accepted": true,
            "consent_version": "2026-12-v1",
            "billing": {
                "country_code": "IN",
                "state_code": "29",
                "gstin": "29ABCDE1234F1Z5"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/tenant/profile"),
        &kb_key,
        &[],
        Some(json!({
            "account_type": "individual",
            "workspace_name": "OD Solo",
            "onboarding_completed": true,
            "consent_accepted": true,
            "consent_version": "2026-12-v1",
            "billing": {
                "country_code": "IN",
                "state_code": "21"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Creating unpaid checkout orders MUST NOT consume invoice sequence numbers
    let (st, ord) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/billing/orders"),
        &admin_key,
        &[],
        Some(json!({
            "order_id": "order_unpaid_1",
            "tenant_id": "tenant_ka",
            "provider": "razorpay",
            "pack_id": "starter_2k",
            "currency": "INR",
            "amount_minor_units": 200000,
            "expected_nano_usd": 23529411764i64
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ord}");

    // 3. Issue first invoice while unregistered -> ORB/26-27/0001 (bill_of_supply)
    let (st, inv1) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/billing/invoices/issue"),
        &admin_key,
        &[],
        Some(json!({
            "tenant_id": "tenant_ka",
            "external_ref": "rzp:pay_1",
            "provider": "razorpay",
            "external_payment_id": "pay_1",
            "currency": "INR",
            "amount_minor_units": 200000,
            "credited_nano_usd": 23529411764i64
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inv1}");
    assert_eq!(inv1["created_now"], true);
    assert_eq!(inv1["invoice"]["invoice_number"], "ORB/26-27/0001");
    assert_eq!(inv1["invoice"]["document_kind"], "bill_of_supply");

    // 4. Re-issuing with same external_ref MUST return exact same ORB/26-27/0001 without incrementing seq
    let (st, inv1_dup) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/billing/invoices/issue"),
        &admin_key,
        &[],
        Some(json!({
            "tenant_id": "tenant_ka",
            "external_ref": "rzp:pay_1",
            "provider": "razorpay",
            "external_payment_id": "pay_1",
            "currency": "INR",
            "amount_minor_units": 200000,
            "credited_nano_usd": 23529411764i64
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(inv1_dup["created_now"], false);
    assert_eq!(inv1_dup["invoice"]["invoice_number"], "ORB/26-27/0001");

    // 5. Enable supplier_tax.gst_registered = true (Odisha 21)
    let (st, ps) = send_req(
        &client,
        Method::PUT,
        &format!("{base}/v1/admin/platform-settings"),
        &admin_key,
        &[(
            "x-admin-reason",
            "Enable GST registration for Phase B3 E2E test",
        )],
        Some(json!({
            "supplier_tax": {
                "legal_name": "ORBIT Systems",
                "address": "Bhubaneswar, Odisha 751001, India",
                "state_name": "Odisha",
                "state_code": "21",
                "sac_code": "998315",
                "gst_registered": true,
                "supplier_gstin": "21ABCDE1234F1Z5",
                "gst_rate_bps": 1800,
                "prices_gst_inclusive": true,
                "invoice_prefix": "ORB"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ps}");

    // 6. Issue for Karnataka GSTIN tenant -> ORB/26-27/0002 (TaxInvoice, 18% IGST, reverse_charge=false)
    let (st, inv2) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/billing/invoices/issue"),
        &admin_key,
        &[],
        Some(json!({
            "tenant_id": "tenant_ka",
            "external_ref": "rzp:pay_2",
            "provider": "razorpay",
            "external_payment_id": "pay_2",
            "currency": "INR",
            "amount_minor_units": 200000,
            "credited_nano_usd": 23529411764i64
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inv2}");
    assert_eq!(inv2["invoice"]["invoice_number"], "ORB/26-27/0002");
    assert_eq!(inv2["invoice"]["document_kind"], "tax_invoice");
    assert_eq!(inv2["invoice"]["tax_mode"], "inter_state_igst");
    assert_eq!(inv2["invoice"]["reverse_charge"], false);
    assert_eq!(inv2["invoice"]["sac_code"], "998315");
    assert!(inv2["invoice"]["igst_minor_units"].as_i64().unwrap() > 0);
    assert_eq!(inv2["invoice"]["cgst_minor_units"], 0);

    // 7. Issue for Odisha tenant -> ORB/26-27/0003 (TaxInvoice, 9% CGST + 9% SGST)
    let (st, inv3) = send_req(
        &client,
        Method::POST,
        &format!("{base}/v1/admin/billing/invoices/issue"),
        &admin_key,
        &[],
        Some(json!({
            "tenant_id": "tenant_od",
            "external_ref": "rzp:pay_3",
            "provider": "razorpay",
            "external_payment_id": "pay_3",
            "currency": "INR",
            "amount_minor_units": 200000,
            "credited_nano_usd": 23529411764i64
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inv3}");
    assert_eq!(inv3["invoice"]["invoice_number"], "ORB/26-27/0003");
    assert_eq!(inv3["invoice"]["tax_mode"], "intra_state_cgst_sgst");
    assert_eq!(inv3["invoice"]["igst_minor_units"], 0);
    assert_eq!(
        inv3["invoice"]["cgst_minor_units"],
        inv3["invoice"]["sgst_minor_units"]
    );

    // 8. Cross-tenant isolation: tenant_od CANNOT read tenant_ka's invoice (404)
    let ka_inv_id = inv2["invoice"]["invoice_id"].as_str().unwrap();
    let (st, _) = send_req(
        &client,
        Method::GET,
        &format!("{base}/v1/tenant/invoices/{ka_inv_id}"),
        &kb_key,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}
